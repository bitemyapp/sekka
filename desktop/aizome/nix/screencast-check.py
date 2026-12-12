"""Shares the screen as a browser does: a ScreenCast portal session on
what the person picks (in Aizome, with its picker), started, and its
PipeWire stream read through the remote the portal opens; then counts
the frames that came. It fails with fewer than MIN_FRAMES (the stream
that froze after one).

    aizome-screencast-check [--live] [--pause-first RELEASE [--pause-seconds S]]
                            [--repaint COMMAND [--repaint-within S]]
                            SECONDS MIN_FRAMES [TYPES]

TYPES is the portal's source types: 1 a display (the default), 2 a
window, 3 either. A share the person refuses exits with the portal's
response (1: cancelled).

By default the stream is read as a browser reads it, frames taken as
they come. --live reads it as a player would: a live source into a sink
that waits on the clock for each frame's timestamp.

--pause-first (with --live) pauses the stream while its first frame is
in flight, as the stream pauses once while a reader links: Aizome holds
the session's first frame, copied but not yet said to be ready
(aizomectl debug-hold-copy), while the reader pauses and resumes.
RELEASE says when the frame goes on its way: `paused`, while the stream
is paused, or `resumed`, once it streams again. Frames are then counted
for SECONDS from the resume, and the first must come within them.
--pause-seconds is how long the stream stays paused before resuming
(1 by default).

--repaint (with --live) runs COMMAND, which should change what is shared,
once a frame has come, and the frame that shows the change must come
within --repaint-within seconds (1 by default). A frame held over a
pause, stamped when it was copied, can make a live reader wait about as
long as the pause before showing the next.
"""

import argparse
import hashlib
import json
import subprocess
import sys
import time

import dbus
import gi
from dbus.mainloop.glib import DBusGMainLoop

gi.require_version("Gst", "1.0")
from gi.repository import GLib, Gst

parser = argparse.ArgumentParser()
parser.add_argument("--live", action="store_true")
parser.add_argument("--pause-first", choices=["paused", "resumed"])
parser.add_argument("--pause-seconds", type=float, default=1)
parser.add_argument("--repaint")
parser.add_argument("--repaint-within", type=float, default=1)
parser.add_argument("seconds", type=int)
parser.add_argument("least", type=int)
parser.add_argument("types", type=int, nargs="?", default=1)
args = parser.parse_args()
if (args.pause_first or args.repaint) and not args.live:
    sys.exit("--pause-first and --repaint read live")
seconds, least, types = args.seconds, args.least, args.types


def hold(what):
    """Aizome's hold on a session's first frame: `hold`, `state` or
    `release`; says what it's doing."""
    done = subprocess.run(["aizomectl", "debug-hold-copy", what], capture_output=True, text=True, check=True)
    return done.stdout.strip()


def release_hold():
    if not args.pause_first:
        return
    try:
        hold("release")
    except Exception:
        pass


if args.pause_first:
    # Before the portal's capture session starts.
    assert hold("hold") == "armed"

try:
    DBusGMainLoop(set_as_default=True)
    bus = dbus.SessionBus()
    portal = bus.get_object("org.freedesktop.portal.Desktop", "/org/freedesktop/portal/desktop")
    screencast = dbus.Interface(portal, "org.freedesktop.portal.ScreenCast")
    sender = bus.get_unique_name()[1:].replace(".", "_")
    tokens = iter(range(1, 1000))


    def request(call, *args, options):
        """A portal request, and the results of its Response."""
        token = f"aizome{next(tokens)}"
        path = f"/org/freedesktop/portal/desktop/request/{sender}/{token}"
        loop = GLib.MainLoop()
        out = {}

        def response(code, results):
            out["code"], out["results"] = int(code), results
            loop.quit()

        bus.add_signal_receiver(response, "Response", "org.freedesktop.portal.Request", None, path)
        options = dict(options, handle_token=token)
        call(*args, dbus.Dictionary(options, signature="sv"))
        GLib.timeout_add_seconds(30, loop.quit)
        loop.run()
        if out.get("code") != 0:
            sys.exit(f"{call._method_name}: response {out.get('code')}")
        return out["results"]


    session = request(screencast.CreateSession, options={"session_handle_token": "aizome"})["session_handle"]
    # What may be shared (the portal asks the person), the pointer in the
    # picture.
    request(screencast.SelectSources, session, options={"types": dbus.UInt32(types), "cursor_mode": dbus.UInt32(2)})
    streams = request(screencast.Start, session, "", options={})["streams"]
    node = int(streams[0][0])
    print(f"portal: PipeWire node {node}, {dict(streams[0][1])}", flush=True)
    fd = screencast.OpenPipeWireRemote(session, dbus.Dictionary({}, signature="sv")).take()
    # Through the portal's remote the stream is the only video source; a
    # video input, as browsers' streams are, for WirePlumber to link it.
    source = (
        f"pipewiresrc fd={fd} do-timestamp=true"
        " stream-properties=props,media.class=(string)Stream/Input/Video"
    )

    # Non-live takes frames as they come, as a browser does; live waits on the
    # clock for each frame's timestamp, as a player does. Both read through
    # fakesink handoffs so corrupted buffers and bus errors fail the check.
    Gst.init(None)
    if args.live:
        spec = source + " ! fakesink name=sink sync=true signal-handoffs=true enable-last-sample=false"
    else:
        spec = source + ",stream.is-live=(string)false ! fakesink name=sink sync=false signal-handoffs=true enable-last-sample=false"
    pipeline = Gst.parse_launch(spec)
    pipeline.set_auto_flush_bus(False)
    came = []
    corrupted = []
    fatal_errors = []


    def on_handoff(sink, buffer, pad):
        now = time.monotonic()
        if buffer.has_flags(Gst.BufferFlags.CORRUPTED):
            corrupted.append(now)
            return
        digest = None
        if args.repaint:
            ok, info = buffer.map(Gst.MapFlags.READ)
            if ok:
                try:
                    digest = hashlib.blake2b(info.data, digest_size=16).digest()
                finally:
                    buffer.unmap(info)
        came.append((now, digest))


    pipeline.get_by_name("sink").connect("handoff", on_handoff)


    def until(what, f, timeout=10):
        deadline = time.monotonic() + timeout
        while not f():
            if time.monotonic() > deadline:
                sys.exit(f"timed out waiting for {what}")
            time.sleep(0.05)


    def node_state():
        """The portal's stream's node: running, idle (paused), suspended."""
        dump = subprocess.run(["pw-dump", str(node)], capture_output=True, text=True).stdout
        return next((o["info"]["state"] for o in json.loads(dump or "[]") if o.get("id") == node), None)


    def errors():
        messages = pipeline.get_bus()
        fatal = []
        while (m := messages.pop_filtered(Gst.MessageType.ERROR | Gst.MessageType.WARNING)) is not None:
            if m.type == Gst.MessageType.ERROR:
                err = m.parse_error()
                fatal.append(err)
                print(f"gstreamer error: {err}")
            else:
                print(f"gstreamer warning: {m.parse_warning()}")
        return fatal


    try:
        pipeline.set_state(Gst.State.PLAYING)
        started = time.monotonic()
        if args.pause_first:
            until("Aizome to hold the first frame", lambda: hold("state") == "holding")
            print(f"first frame held, {len(came)} frames so far", flush=True)
            # The reader pauses: the portal's stream, with nothing else to feed,
            # pauses too.
            pipeline.set_state(Gst.State.PAUSED)
            until("the stream to pause", lambda: node_state() in ("idle", "suspended"))
            print(f"stream {node_state()}", flush=True)
            if args.pause_first == "paused":
                hold("release")
            # Stay paused for pause_seconds (letting the portal hear of a
            # paused release, or aging the held frame's pre-pause timestamp
            # before a resumed release); record what the stream went through.
            went = []
            end = time.monotonic() + args.pause_seconds
            while time.monotonic() < end:
                if (now := node_state()) not in went[-1:]:
                    went.append(now)
                time.sleep(0.2)
            print(f"while paused: {' then '.join(map(str, went))}", flush=True)
            # Counted from here: a frame kept over the pause can come at once.
            # Keep `corrupted` intact across the whole run.
            came.clear()
            started = time.monotonic()
            pipeline.set_state(Gst.State.PLAYING)
            until("the stream to resume", lambda: node_state() == "running")
            print("stream running", flush=True)
            if args.pause_first == "resumed":
                hold("release")
            assert hold("state") == "off"
        repainted = None
        if args.repaint:
            until("a frame to repaint over", lambda: came, timeout=seconds)
            shown = len(came)
            before_digest = came[-1][1]
            if before_digest is None:
                sys.exit("could not map pre-repaint frame to verify pixel change")
            asked = time.monotonic()
            subprocess.run(args.repaint, shell=True, check=True)
            # Waits past the bound, to say how late a late frame came. Only a
            # frame whose pixels changed from the pre-repaint picture counts.
            deadline = asked + args.repaint_within + args.pause_seconds + 5
            while time.monotonic() < deadline:
                for ts, digest in list(came)[shown:]:
                    if digest is not None and digest != before_digest:
                        repainted = ts - asked
                        break
                if repainted is not None:
                    break
                time.sleep(0.01)
            print(
                "repainted: "
                + (f"the next frame {repainted:.2f} s after" if repainted is not None else "no changed frame after")
            )
        time.sleep(max(0, started + seconds - time.monotonic()))
        frames = [t - started for t, _ in list(came) if t - started <= seconds]
        caps = pipeline.get_by_name("sink").get_static_pad("sink").get_current_caps()
        print(f"negotiated: {caps.to_string()[:200] if caps else None}")
        fatal_errors.extend(errors())
    finally:
        pipeline.set_state(Gst.State.NULL)
        fatal_errors.extend(errors())
    print(f"frames: {len(frames)} in {seconds} s" + (f", the first after {frames[0]:.2f} s" if frames else ""))
    if corrupted:
        sys.exit(f"received {len(corrupted)} corrupted buffer(s)")
    if fatal_errors:
        sys.exit(f"gstreamer reported fatal error(s): {fatal_errors}")
    if len(frames) < least:
        sys.exit(f"only {len(frames)} frames in {seconds} s (at least {least} expected)")
    if args.repaint and (repainted is None or repainted > args.repaint_within):
        sys.exit(f"the repaint wasn't shown within {args.repaint_within} s")
finally:
    release_hold()
