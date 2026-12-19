# xdg-desktop-portal-wlr

Aizome's NixOS module builds the screen-sharing portal,
xdg-desktop-portal-wlr, with seven commits of Sekka's own:
[`desktop/aizome/nix/xdg-desktop-portal-wlr-captures.patch`](../../../desktop/aizome/nix/xdg-desktop-portal-wlr-captures.patch),
against 0.9.0. [Aizome's compositor notes](../../../desktop/aizome/docs/compositor.md)
say what they change in Aizome. On 2026-11-30 the portal's `master` is
0.9.0 itself (8388b8a6), so the patch applies there as it is.

None of the seven has been sent. Three of them do what an open pull request,
[#407](https://github.com/emersion/xdg-desktop-portal-wlr/pull/407), also does.
Nothing upstream touches the bugs the other four fix.

| Sekka's commit | What it fixes | Upstream, 2026-11-30 |
| --- | --- | --- |
| 1/7, forget the retry timer when destroying the cast | A crash closing a share while the retry timer is armed: the timer is destroyed twice | #407 changes the same code another way |
| 2/7, cancel a capture before its buffer goes back to PipeWire | The compositor writing into a buffer already queued or removed, and a delayed capture firing after a resume as a second frame on the session (`duplicate_frame`) | 0.9.0 cancels once the buffer has gone ([#405](https://github.com/emersion/xdg-desktop-portal-wlr/pull/405)); #407 cancels before, as this does |
| 3/7, keep a paused capture's buffer instead of queuing it | A live reader stalling after one frame: the pause as it links sent out an unfilled buffer stamped zero | In #407: proposed there from Sekka on 2026-10-20, and taken in by its author (first as 521b8be) |
| 4/7, let a pause keep a capture in flight | A window or screen that doesn't change staying blank: the pause cancelled a frame the compositor had already copied | Nowhere: #407 still cancels the capture in flight |
| 5/7, stop when queuing a buffer destroyed the cast | The portal using a cast it freed, after a y-inverted wlr-screencopy frame | Nowhere. Prepared for `master`: [y-invert-use-after-free.patch](y-invert-use-after-free.patch) ([The y-invert fix](#the-y-invert-fix)) |
| 6/7, stamp a frame kept over a pause when it goes out | A live reader holding the next frame back for as long as the pause lasted | Nowhere; needs 4/7 |
| 7/7, reject y-invert as it arrives, and stamp a late ready | The portal destroying the stream inside its own state callback, when a frame kept over a pause was y-inverted; a live reader held back as long as the pause by a frame in flight over it whose ready came only after the resume; a buffer the compositor refused while paused captured into again on resuming | Nowhere; needs 4/7 and 6/7 |

## Why they haven't been sent

The portal follows emersion's organisation-wide
[contribution guidelines](https://github.com/emersion/.github/blob/main/CONTRIBUTING.md#use-of-llms).
They consider a patch written with an LLM's help only if:

- its author understands it fully and sends it: autonomously acting tools may
  not contribute;
- no LLM wrote its title, description or comments;
- its author signs it off under the Developer Certificate of Origin (a
  `Signed-off-by` trailer);
- it discloses the LLM's use, for instance with an `Assisted-by` trailer.

Sekka's seven commits, their messages and their comments were written with
Claude Code. So Claude can't send them, and their text can't go upstream as it
is: whoever sends them writes the messages, any comments and the description
in their own words, and signs off. On 2026-10-29 emersion pointed #407's author
to the same section, asked for a history that follows the guidelines, and said
they don't want to review and maintain a test suite (#407 had added one).

## The y-invert fix

[y-invert-use-after-free.patch](y-invert-use-after-free.patch) is one commit
for `master` at 8388b8a6. Its code has no comments, and its message is a
placeholder to replace.

`xdpw_pwr_enqueue_buffer()` destroys and frees the cast when the frame is
flagged y-inverted, which only wlr-screencopy's `flags` event does. Each of its
callers then went on through the freed pointer:

- `wlr_frame_done()` (`wlr_screencopy.c`) finished the frame and triggered the
  stream.
- `ext_frame_ready()` (`ext_image_copy.c`) cleared the buffer's damage and
  triggered the stream.
- The stream's PAUSED handler (`pipewire_screencast.c`), which queues the
  buffer of a capture in flight, fell through to clear `pwr_stream_state` and
  disarm the retry timer.

The fix rejects `y_invert` in `wlr_frame_flags()`, before anything is queued,
resets `y_invert` when a buffer is dequeued, and has
`xdpw_pwr_enqueue_buffer()` return false when it destroyed the cast, so each
caller returns. Destroying the cast closes the capture session, which destroys
the wlr-screencopy frame, so no further callbacks fire on the freed cast.
`ext_frame_failed()` already returns right after `xdpw_pwr_enqueue_buffer()`.

That needs the cast to know its frame. 0.9.0 records
`cast->wlr_session.wlr_frame` only in the shm `buffer` event, so with a
compositor that offers only DMA-BUF the frame is never destroyed, on teardown
or after each capture. The patch also records it as `wlr_register_cb()`
creates it, as Sekka's 2/7 does, and first finishes any frame still recorded.
That is a fix of its own: the guidelines ask for a history of recipe-style
commits, so whoever sends the patch should split it in two, the frame first.

It differs from Sekka's 5/7 in two ways. It covers the PAUSED handler, where
Sekka's 3/7 keeps the buffer instead of queuing it. It has no resume branch,
since that comes with Sekka's 4/7. Like Sekka's 7/7, it rejects y-invert at
the `flags` event.

On 2026-12-09, as it is now, it built on wx-workstation with gcc 16.2.0 and with
clang 21.1.8, with Nixpkgs c5553051's build inputs and the project's own warning
options (`warning_level=2`, `werror=true`), and without warnings. It has never run
against a compositor that flags a frame y-inverted. Aizome flags none
(`aizome-comp-core/src/protocols/screencopy.rs`), and Sekka's checks share
through ext-image-copy-capture, which has no such flag. The bug and its fix
are from reading the code.

To send it, from a clone of <https://github.com/emersion/xdg-desktop-portal-wlr>:

```sh
git switch -c fix/y-invert-use-after-free 8388b8a6
git am path/to/sekka/docs/upstream/xdg-desktop-portal-wlr/y-invert-use-after-free.patch
git commit --amend -s
```

The last command opens the message to rewrite; add an `Assisted-by` trailer
there. Then push the branch to a fork and open the pull request, with a
description of its own.

## The pause fixes

4/7, 6/7 and 7/7 are new upstream. They rest on 2/7 and 3/7, which do what
#407 does. #407 conflicts with `master` and hasn't changed since 2026-10-29. There
are two ways to send them:

- On #407, tell its author that cancelling the capture in flight at a pause
  loses a frame the compositor may already have copied, since an
  ext-image-copy-capture compositor may send a session's later frames only once
  its source changes, and that a frame kept over a pause, or in flight over
  it, needs a new stamp. The fix then goes in through #407.
- As a pull request of its own after the y-invert fix: Sekka's 1/7 to 4/7, 6/7
  and 7/7, rewritten as above, saying how it relates to #407.

On 2026-10-21 #407's author asked for a retest of their 0.8.4 branch in
Sekka's VM, and nobody has answered. Sekka has since moved to 0.9.0 and its own
series.

Sekka's session check (`legacyPackages.x86_64-linux.aizome-checks.session`,
[#460](https://github.com/bitemyapp/sekka/pull/460)) shows what each fix does
on 0.9.0, sharing from Aizome. Aizome holds a session's first frame while a
live reader pauses and resumes, then releases it:

- A still window released while paused: one frame, 0.03 s after the resume.
  With 1/7 to 3/7 only, no frame in 5 s (2026-11-30).
- The same, paused for 3 s, then the window changes: the change showed
  0.03 s later. Without 6/7, 3.04 s later (2026-12-01).
- The same, but released only after the resume, so that its ready comes late
  with a stamp from before the pause: the change showed 0.02 s later. The
  changing screen released that way got 103 frames in 6 s; without 7/7, 11
  (2026-12-09, with Aizome stamping a frame when it copies it).
- Paused for 6 s: no frame after the resume, with 1/7 to 6/7 (2026-11-30). WirePlumber
  suspends a stream idle for 5 s, which removes its buffers and the kept frame
  with them. Neither the series nor #407 covers that case.

## When Sekka's copy goes

When Nixpkgs moves to a portal release, check each commit against it. Drop
the ones the release has, upstream's version or another fix, and run the
session check. If a commit stops applying before then, port it; don't drop
it.
