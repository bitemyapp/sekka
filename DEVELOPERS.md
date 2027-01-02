# Developing Sekka

Sekka is the source home for the ISO, Genkan installer, Aizome and Tatami desktops, Yukimi system manager, and Kakehashi USB writer. Work on a short-lived topic branch from `main`, open a pull request, squash-merge it, and delete the topic branch. Keep branch history linear: use rebase pulls (`git pull --rebase`), rebase topic branches onto `main` instead of merging `main` into them, never create merge commits, and push rebased PR branches with `--force-with-lease`. There is no `stable`, `develop`, or release branch. Releases identify a commit with a version tag. The `nightly` branch, which installed systems follow, belongs to the nightly workflow alone; never push to it.

## Repository map

| Path | Responsibility |
| --- | --- |
| `flake.nix`, `flake.lock` | Public outputs and the authoritative external dependency lock |
| `installer/genkan/` | Genkan: backend and privileged helper (`rust/`), window on Aizome's kit (`ui/`), system modules, application catalog, storage tests |
| `desktop/aizome/` | Sekka's own desktop: compositor, shell, apps, NixOS module, VM checks, its docs |
| `desktop/aizome/sukumo/` | Sukumo, Aizome's toolkit: the Wayland engine and native Rust toolkit, from Sidestep |
| `desktop/tatami/` | Desktop module, configuration, Rust commands, Displays app, wallpapers |
| `apps/yukimi/` | Privileged helper, CLI, and store/configuration/system libraries |
| `apps/kakehashi/` | Cross-platform USB writer: GPUI window, privileged helper, drive and image library |
| `modules/`, `templates/` | Live ISO and the installed-system flake template |
| `nix/` | Component integration, packages, application resolution, prebuilt systems |
| `rust/`, `scripts/` | Image, VM, diagnostics, USB and release tooling |
| `services/sekka-discord/` | Standalone Rust service announcing public Sekka GitHub activity in Discord |
| `site/` | The sekka.computer website generator and [Markdown blog posts](#writing-a-blog-post) |
| `aizome-site/` | The aizome.computer website generator |
| `tests/` | Generated-system configuration matrices, integration checks and [performance harnesses](docs/performance/README.md) |
| `docs/` | Architecture, migration notes, screenshots, historical evidence, [gaming notes](docs/gaming/README.md), [incident records](docs/incidents/README.md), [performance records](docs/performance/README.md), the [implicit state machine catalog](docs/implicit-state-machines.md) and the [state-machine crate evaluation](docs/state-machine-crates.md), brand, patches sent upstream |

The initial import preserves component layouts and separate Cargo workspaces, and Aizome, which joined later, keeps its own workspace in `desktop/aizome` ([migration record](docs/migration.md#aizome)). There are no submodules or remote first-party flake inputs. Sukumo, Aizome's toolkit, is a workspace of its own inside `desktop/aizome` ([Sukumo](#sukumo)). `nix/components.nix` adapts the local components to the existing integration interface; its `calamares` name and the `calamares.*` options are compatibility names, not another source repository.

Sidestep (whose engine and native toolkit Sukumo continues), Upleft, Omperor, upstream forks, and Arch/Omarchy packaging stay outside Sekka. Add package definitions and pinned dependencies when the distro needs them.

## Discord repository notifications

`nix build .#sekka-discord --no-update-lock-file` builds the standalone Rust
bot, embedded Diesel/SQLite migrations, and the Python security monitor and
deployer that run beside it under identities of their own.
`nixosModules.sekka-discord` supplies the hardened system services. Yuki
accepts signed GitHub webhooks on loopback behind Cloudflare Tunnel and posts
through Discord REST; no Discord gateway or privileged intents are needed.
Commands are `setup`, `check`, `smoke`, `run`, and read-only `preview`.
`preview` renders recent public GitHub events without Discord requests or
state writes. `run` requires an explicit `DISCORD_CHANNEL_ID`.

The dedicated **Yuki (manual)** workflow (`.github/workflows/yuki.yml`) has
only `workflow_dispatch`: no push, pull-request, schedule, or dependency-change
trigger. It builds/tests `.#sekka-discord` and smoke-checks the packaged CLI on
the sandboxed `sekka-builder`, from `main` only, with read-only repository
permissions and no production credentials. The job itself deploys nothing and
publishes no releases, but a host with deployment enabled takes each successful
run as its request to deploy that commit ([Deploying from main](#deploying-from-main)).
Invoke it after merging a Yuki change:

```sh
gh workflow run yuki.yml --ref main
```

The fixed source is public `bitemyapp/sekka` activity: PRs, issues,
comments/reviews, releases, pushes, discussions, branch/tag changes and wiki edits.
Stars and forks are omitted. Reduced Events API payloads may provide only a
PR/issue number rather than a title; the message still links to the item.
Mentions are disabled.

### Durable receipt and delivery behavior

On every start, deployed Yuki opens `/var/lib/sekka-discord/state.sqlite3`, binds
`127.0.0.1:8787`, then starts Events API catch-up. The listener verifies
`X-Hub-Signature-256` against the exact body, validates the public repository's
ID/name, and commits the delivery receipt and outbox transaction before HTTP 202.
Payloads are bounded to 25 MiB. Missing, malformed, or duplicate signature
headers receive 401, bad delivery or event headers 400, and a declared length
over the bound 413, all without reading the body; a well-formed signature is
authenticated against the exact bytes, as they are read, before JSON parsing.
Body reads have a 10-second deadline and requests a 20-second
deadline. Oversized bodies receive 413; malformed payloads 400; wrong/private
repositories 403; uncommitted receipts 503. The local `/healthz` route is not
exposed by the tunnel. Rejections are counted in bounded 60-second journal
summaries rather than logging attacker-controlled request content. Outbound REST
responses are limited to 16 MiB; redirects and inherited HTTP proxies are
disabled.

A body is the only proof of the secret, so the listener has to read one for
anyone who sends it. Senders it has not verified take none of the workers and
a stated amount of memory; what they can still cost a signed delivery is listed
after the bounds:

- Reading a body takes no slot. A sender that stalls holds only the bytes it has
  sent, until its deadline.
- Each connection may hold a request head and the first 256 KiB of a body. A
  head of up to 64 KiB is taken however it arrives. The bound is checked
  between reads, so a larger head that arrives in large reads can be taken up
  to just under 128 KiB: 100,224 bytes sent in one write were taken and 118,224
  were refused with 431, as is a head with more than 100 header fields. Bodies
  needing more than their 256 KiB draw on one shared allowance of 50 MiB; one
  that finds it used up receives 503 at once. A delivery under 256 KiB, which
  is nearly every delivery GitHub sends, is never crowded out by larger ones.
- The listener holds at most 128 connections, well under the unit's 1,024 file
  descriptors, and serves one request on each. When all places are taken, a new
  connection gets one by closing, without an answer, the connection that has
  gone longest without showing the secret. A connection with no complete
  request head after 5 seconds is closed, and every connection after 30.
- The two workers that parse and commit are taken only after the signature
  verifies. A verified delivery waits for one until its deadline, then receives
  503; workers still running after an HTTP timeout or disconnect stay counted.

Before a signature verifies, the listener therefore holds at most
128 × (128 KiB + 256 KiB) + 50 MiB = 98 MiB of heads and bodies for all senders
together. Verified bodies stay inside the same allowances until they are
committed. The process's memory runs above what it holds: with 81.5 MiB of
unverified bodies held on 126 connections it measured about 126 to 146 MiB
resident, and up to about 200 MiB over runs of abusive connections among
signed deliveries, the longest 15 minutes, against the unit's limit of
512 MiB.

The limits that remain:

- A delivery shows the secret only with its last byte, so while it is arriving
  it gives way like any other connection: once 128 further connections have
  arrived behind it, it is closed without an answer and nothing is committed.
  Its sender sees the connection end; caddy and nginx in front of the listener
  answered 502. Requests that stall at the body hold a place for 10 seconds
  each, so about 13 of them a second keep every place taken. Past that the
  rate decides: with 100 arriving a second, all ten signed 2 MiB deliveries
  that took 2 seconds to arrive were closed, and all ten that took 1 second
  were taken. Small deliveries written in one piece were all taken, 1,500 of
  1,500, while 36,000 silent connections a second arrived.
- More than 128 deliveries at once lose the excess in the same way. Of 128
  small signed deliveries started together all were taken; of 200, about 140;
  of 400, about 165.
- A delivery over 256 KiB can receive 503 while unverified senders have filled
  the shared 50 MiB, which they must keep refilling every 10 seconds.
- A process on the host itself can still open connections faster than the
  listener closes them.

Connections closed for giving way or for sending no request head are counted
with the rejections, in the one number: the journal does not say which they
were.

Diesel uses SQLite WAL, full synchronous commits, and an exclusive state-directory
lock. Receipts are unique by source and source ID; a delivery ID reused with
different signed bytes is rejected. Webhook GUIDs and Events API IDs are not
interchangeable: both map to shared semantic notification keys. Notification
states are `pending`, `sending`, `sent`, or `suppressed`; successful sends retain
the Discord message ID. Neither the receipt ledger nor sent identities are pruned.

Dispatch waits for successful startup catch-up, including legacy identity
mapping. Catch-up failures retry without taking the listener down. There is
no periodic Events API polling after catch-up. A one-time transaction imports
the former `state.json` checkpoint; that file remains an untouched backup and is
not read again after import. Never delete the SQLite database to restart Yuki.
The original activation cutoff and destination channel are persisted: older
events are suppressed, but unseen events during later downtime are eligible.
Changing the environment cutoff does not reset an existing database, and
reusing it for a different channel is rejected.

Before a Discord POST, Yuki durably changes the notification to `sending`.
Messages have a stable SHA-256 footer marker and a short enforced Discord nonce.
After a crash or uncertain network response, Yuki searches paginated channel
history for its own marker and records the recovered message ID. It never
blindly reposts an ambiguous send: absent messages remain `sending`, with an
`UNRESOLVED` journal entry for operator review. Definite HTTP rejections can be
retried. Discord has no permanent transactional exactly-once send API; this
policy prioritizes avoiding duplicates over automatically retrying an uncertain
send that might never have reached Discord. Do not manually reset `sending`
rows without checking message history.

The [GitHub Events API](https://docs.github.com/en/rest/activity/events) retains
at most 300 events within 30 days, with documented latency of 30 seconds to six
hours. Startup backfill cannot recover actions absent from that feed, including
events not yet published at restart. GitHub does not automatically redeliver a
failed webhook; inspect and redeliver failed deliveries after an outage.
Feed gaps are logged when the retained limit has no known receipt overlap.
`GITHUB_TOKEN_FILE` optionally supplies a separate least-privilege read-only
token; do not copy a personal CLI credential. Rate-limit waits are honored and
authentication never expands the public repository boundary.

Some schemas have no shared occurrence identity. Repeated create/delete
lifecycles of the same ref and identical ref/before/after force-push cycles
coalesce rather than risk duplicate announcements. Same-second repeated edits
or transitions can also coalesce; review edits are ignored because they lack a
shared edit timestamp. Timestamp-free webhook forms use receipt time only for
cutoff metadata, so a delayed historical delivery of such a form can pass the
cutoff. Wiki identities use page-name/SHA sets.

### Workstation deployment and credentials

The deployed bot is **Yuki** (application/user ID `1567725866363129876`) in
**Sekka Community** (`1559653243657912460`). Its destination is the community's
existing [`#notifications`](https://discord.com/channels/1559653243657912460/1567727550858399875)
channel (`1567727550858399875`), pinned through `DISCORD_CHANNEL_ID`.
Do not create a second notifications channel during redeployment. Its profile
image is the official `docs/brand/logos/sekka-app-icon.svg`, rasterized at
512×512 without changing the artwork or colours. No privileged intents or
Administrator permission were enabled.
Its matching 17:6 profile banner is `docs/brand/logos/yuki-banner.svg`, generated
by `docs/brand/generate.py` with outlined JetBrains Mono and the same crest.

Webhook deployment verification on 2026-11-05: both local and workstation Nix
builds passed all 30 tests. Real PR #286 comment `6648782480` reached Discord as
message `1567740647811850352` in 2.651 seconds; GitHub recorded HTTP 202.
Redelivering GUID `0220aa30-d8c8-11f1-90ca-d6a1a0a09a00` produced one durable
receipt and one sent notification, with the replay logged as `duplicate`.
An unsigned public request received 401; public `/healthz` received 404.
During a controlled listener outage, comment `6648828594` received webhook
HTTP 502. After it appeared as Events API event `19184889309`, restarting Yuki
delivered Discord message `1567741598316368004` from backfill. Subsequent
webhook redelivery added the webhook receipt without another notification.
Both events now have API and webhook receipts sharing one sent row each.
Simulating the missing SQLite commit after the first accepted Discord send
also recovered the original message ID from real channel history on restart,
without reposting. The database passed `PRAGMA integrity_check`; both units were
enabled/running with `Linger=yes`. These checks did not include a host reboot.

The deployment target is `wx-workstation`. The receiver, connector and monitor
now run as separate system identities `yuki` (UID/GID 980), `yuki-tunnel` (981)
and `yuki-monitor` (982), with no login shell, Docker group, wheel group, or
access to the operator home. These IDs must be unused before enabling the module.
The monitor alone has `systemd-journal` membership. The old operator-owned user
units are retired; lingering is no longer part of Yuki's deployment.

Configure a NixOS host with the root flake's module and package:

```nix
{
  imports = [ inputs.sekka.nixosModules.sekka-discord ];
  services.sekka-discord = {
    enable = true;
    package = inputs.sekka.packages.x86_64-linux.sekka-discord;
    alertUserId = "869288104790458388";
    lanNetworks = [ "192.168.1.0/24" ];
    credentialsDirectory = "/etc/sekka-discord";
  };
}
```

The current workstation keeps a root-owned copy of the module in
`/etc/nixos/sekka-discord-service.nix`, imported through `sekka-discord-host.nix`,
and the narrowly filtered package source under `/etc/nixos/yuki/`. This lets its
existing installed flake build the same package without depending on an operator
checkout or an unpublished branch. Update that source and module together.
Build locally, copy the derivation with
`nix copy --derivation --to ssh-ng://wx-workstation <derivation-path>`, and realise
it remotely with `nix-store --realise <derivation-path>`. The workstation rejects
unsigned binary closures; do not weaken the trusted-key policy to deploy.

The hardened services are active now. The complete NixOS generation was built
and registered with `switch-to-configuration boot`, without switching/restarting
the running desktop or CI services. Until reboot, the matching service units are
under `/run/systemd/system`; the system profile roots the permanent generation.
Do not roll the system profile back to the pre-hardening generation without
accounting for these services. A host reboot has not been exercised.

Two parts described below were not running on the workstation as of 2026-11-10.
Its monitor is the build from before `lanNetworks` existed and its unit lists no
prefixes, so successful SSH logins from the home network are still reported.
Deployment from `main` is not enabled: the host has no `yuki-deploy` identity,
deployer unit or profile, and Yuki changes only when root rebuilds it from the
`/etc/nixos` copies. Both start once those copies are updated to a revision
that has them and that generation is activated.

The remotely managed Cloudflare tunnel is `yuki-sekka`
(`d6f32ec8-1638-4ea6-ad54-3090496b2be7`). Its proxied
`yuki.sekka.computer` CNAME targets that UUID under `cfargotunnel.com`.
Ingress matches that hostname and `^/github/webhook$` to
`http://127.0.0.1:8787`; the final catch-all rule is `http_status:404`.
No host ingress port or Cloudflare Access login is needed for GitHub.
Repository webhook `707588947` uses
`https://yuki.sekka.computer/github/webhook`, JSON, verified TLS, and the shared
signing secret. It subscribes to `create`, `delete`, `discussion`,
`discussion_comment`, `gollum`, `issue_comment`, `issues`, `public`,
`pull_request`, `pull_request_review`, `pull_request_review_comment`, `push`,
and `release`.

Use a Discord bot account, not a Discord user token. Normal operation needs
View Channels, Send Messages, Embed Links and Read Message History (role bitset
`84992`). The deployed managed role's former Manage Channels grant was removed
through the owner's Discord session and verified through the API; Administrator,
Manage Roles and Manage Webhooks are also absent. `setup` alone needs temporary
Manage Channels permission if it must create a channel; remove that grant
afterwards. Existing deployments must keep their pinned notifications channel.

Keep `/etc/sekka-discord/` root-owned mode `0700`, with these root-owned files
mode `0600`, outside source control and the Nix store:

- `bot-token`: Discord bot token.
- `webhook-secret`: random shared GitHub signing secret, at least 32 bytes.
- `tunnel-token`: credential for this Cloudflare tunnel, not an account API token.
- `service.env`: `DISCORD_GUILD_ID` and `DISCORD_CHANNEL_ID`. For the existing
  deployment, `SEKKA_ACTIVATED_AT=2026-11-05T02:31:10Z` preserves Yuki's original
  activation across JSON migration; a new database otherwise defaults to now.

Systemd `LoadCredential` exposes only each service's required secrets: the bot
gets the Discord token and webhook secret, the connector only its tunnel token,
and the monitor only the Discord token. The source credential directory is hidden
inside every sandbox. The module supplies the runtime paths and loopback binding;
the standalone CLI retains its home-directory defaults for operator use.
Neither host ingress ports nor a Discord gateway connection are required.

### Deploying from main

With `services.sekka-discord.deploy.enable`, a host deploys Yuki's package from
each successful **Yuki (manual)** run on `main` made after it began looking.
Nothing on GitHub can reach the host for this: the runner keeps its unprivileged
identity, the workflow its read-only token, and there is no deploy key or host
credential anywhere. The host pulls instead. `sekka-discord-deploy.timer` runs
the deployer every three minutes as `yuki-deploy` (UID/GID 983), a fourth
isolated identity whose own egress is public HTTPS, fixed DNS and the bot's
loopback health check. Each tick:

1. Asks GitHub's API, with a conditional request, for the latest successful
   `workflow_dispatch` run of `yuki.yml` on `main`. The run and its source must
   be this repository, and every job of that run attempt must have succeeded: a
   job skipped by the workflow's main-only guard is not a build.
2. Takes that run only if it is newer than every run the host has settled and
   its commit is the head of `main` or one of its ancestors, as described below.
3. Builds the run's commit itself, `github:bitemyapp/sekka/<commit>#sekka-discord`,
   as an untrusted Nix user. The daemon builds or substitutes from its own trusted
   caches, and the package's tests run as part of the build.
4. Switches `/var/lib/sekka-discord-deploy/profile` to the result and asks for a
   restart. `sekka-discord-deploy-restart.path` sees the request arrive and runs
   `systemctl restart sekka-discord.service` as root; root never reads the request
   or the profile.
5. Requires the restarted bot to answer `/healthz` and stay up for ten seconds,
   and the monitor's first tick on the new package to succeed if its last one did.
   Otherwise it returns to the package deployed before, or removes the profile
   when there was none, restarts the bot again, and records that run attempt as
   failed, never to be retried; re-running the workflow is a new attempt.

The deployer never goes back to an earlier run and does not take a run's word
for its branch. Its first tick on a host records the latest run that has
succeeded and deploys nothing: a run that had finished before the host looked
was not a request to it, and its commit can be far older than the package the
host already runs. After that a run is deployed only if its number is higher
than that first one's and than every run deployed since. A run still in
progress at the first tick has a higher number than the one recorded, so it is
deployed when it succeeds. Run numbers only grow, so an older run becomes the
latest only when later runs are deleted, and the deployer refuses it. The commit
must also be the head of `refs/heads/main` or an ancestor of it, which the
deployer asks GitHub about by commit: a run dispatched on a tag named `main`
reports the same branch name and takes its workflow from the tag's commit. Both
refusals reach the owner as a failed deployment. Another attempt of the run the
host first recorded is not deployed either; dispatch a new run.

The bot and monitor units run whatever the profile holds, and the host's `package`
while there is no profile: before the first deployment that passes its checks,
and again after one that fails them with nothing deployed before. Once a
deployment has passed, the profile outranks the host's `package`, a newer one
from a later rebuild included, until the profile link is removed. The connector
is untouched. Profile generations are garbage-collector roots, the newest five
are kept, and they survive reboots. The switch is recorded in the deployer's
private state first, so a deployment interrupted midway is rolled back by the
next tick rather than trusted. A failed build is retried twice, 15 minutes
apart. Failed, refused or rolled-back deployments reach the owner as a security
DM; successful ones are in the journal:

```sh
systemctl list-timers sekka-discord-deploy.timer
journalctl -u sekka-discord-deploy -u sekka-discord-deploy-restart
readlink -f /var/lib/sekka-discord-deploy/profile
```

Whoever can push to `main` chooses the code Yuki runs once a run is dispatched,
as merging already did; `main` is unprotected, and `bitemyapp` is the only
collaborator. Whoever can only dispatch workflows deploys the head of `main` and
nothing else. A deployed commit, or a compromised deployer, runs any code as
`yuki` and `yuki-monitor` with everything those identities hold: the bot token,
the webhook secret, read access to the whole system journal, and the monitor
that would report it. It can restart the bot at will. While building it also has
network access that the egress policy does not cover: the build goes through the
Nix daemon, whose fixed-output derivations run as build users on the host's
network and so reach the LAN and loopback services that Yuki's own identities
cannot. It gains no root and no Nix trust. Only the package deploys this way: the
units, sandboxing, egress policy, module options and the deployer itself come
from the host's configuration and change only when root rebuilds it. A package
needing a newer module fails its health checks and is rolled back; after
updating the host's module, run the workflow again, because the failed attempt
is not retried. Rolling back does not undo SQLite migrations a newer bot
applied. Polling is unauthenticated: at most 20 requests an hour from the host's
address, of GitHub's 60, and up to three more for each run it considers.

The deployer is not enabled on wx-workstation yet. To enable it, update the
module and package copies in `/etc/nixos` to a revision that includes the
deployer, add `deploy.enable = true;` to `services.sekka-discord` in
`sekka-discord-host.nix` and activate that generation. Wait for the deployer's
first tick, which logs `DEPLOY baseline`, and only then dispatch the workflow. A
run that had already succeeded by then is the one the first tick records, and
it is never deployed; dispatch another. A run dispatched earlier that is still
in progress at the first tick is deployed when it succeeds. To go back to the
host's own package, stop
`sekka-discord-deploy.timer`, remove the profile link and restart
`sekka-discord.service`. `checks.sekka-discord-deploy` exercises the first tick,
deployment, both kinds of rollback, skipped, older and off-`main` runs and a
reboot in VMs, with stand-ins for the bot, monitor, connector and GitHub's API.

### Host isolation and security alerts

All three long-lived workloads have a read-only system filesystem, hidden home
directories and privileged sockets, private temporary files/devices, no
capabilities, no privilege escalation, restricted syscalls/address families,
hidden other-user processes, and limits of 512 MiB RAM, one CPU, 64 tasks and
1,024 file descriptors. Only their own state directories are writable persistently.
The receiver and connector cannot create Unix-domain sockets; the monitor needs
them for read-only systemd status queries, governed by the system bus policy.

`sekka-discord-firewall.service` installs its own `inet yuki` nftables table
before the services start. It affects only Yuki's dedicated UIDs, not SSH,
CI, Docker or other host traffic. Established replies are allowed. New egress:

- Receiver: public IPv4 HTTPS and DNS to `1.1.1.3`; no new loopback, host-address,
  private/LAN, link-local/metadata, reserved or multicast connections.
- Connector: only Cloudflare's `198.41.192.0/24` and `198.41.200.0/24` edge
  addresses on TCP/UDP 7844, fixed DNS, and `127.0.0.1:8787`.
- Monitor: public IPv4 HTTPS, fixed DNS, and the two local health endpoints.
- Deployer, when enabled: public IPv4 HTTPS, fixed DNS, and `127.0.0.1:8787`.
  It also reaches the Nix daemon's socket as an untrusted user.
- New IPv6 egress is blocked, including globally addressed LAN neighbors;
  IPv4 remains available. Expected IPv6 fallback failures are counted but not
  logged as incidents. Other denies produce kernel summaries, rate-limited to
  five packets/minute with a burst of five. Counts in DMs are observations,
  not a complete packet audit.

The public tunnel still exposes only the exact webhook path. Even a compromised
connector or changed remote ingress route cannot connect to host SSH, Docker,
Nix, LAN services, or unrelated loopback listeners under this policy.

That table can be deleted, and a ruleset flush by other firewall tooling takes it
too, while the units stay active: `sekka-discord-firewall.service` only records
that it once loaded it. So each unit also carries `IPAddressDeny=` for the same
private, shared-address, link-local, reserved and multicast IPv4 ranges and for
all of IPv6. systemd enforces it in the unit's own control group, on packets in
both directions, and no change to the tables reaches it. The two layers do not
enforce the same things:

- The LAN, other private IPv4 destinations and IPv6 are refused by both.
- Loopback and the host's own public addresses are refused by the table alone.
  The unit filter leaves loopback open, because the units reach each other there.
- Ports, the fixed resolver and which identity may reach which public address
  are the table's alone. Without it the connector, for one, can reach any public
  address on any port.
- The table applies to Yuki's identities wherever they run; the unit filter
  applies to what runs inside the units. Builds that the deployer asks of the Nix
  daemon run under neither, as described under [Deploying from main](#deploying-from-main).
- The table refuses at once and logs; the unit filter drops in silence, so a
  connection it stops times out and no denied-egress alert follows.

After activating a generation that has the unit filter, check that it took
effect. `systemctl show -p IPAddressDeny sekka-discord.service` lists the ranges
whether or not they are enforced; systemd starts a unit without the filter, with
one warning in the journal that the system does not support BPF/cgroup
firewalling, when the kernel or control-group setup cannot attach it. With
`bpftool`, `sudo bpftool cgroup show /sys/fs/cgroup/system.slice/sekka-discord.service`
shows the ingress and egress programs. Then confirm that a webhook still reaches
Discord, that `systemctl status sekka-discord-tunnel` shows registered
connections and that the monitor's next tick succeeds: they prove the resolver,
Discord, GitHub and Cloudflare's edge are still within reach.
`checks.sekka-discord-deploy` proves both directions in a VM, from inside the
units, with the table present and after `nft delete table inet yuki`.

`sekka-discord-monitor.timer` invokes the monitor roughly every 60 seconds. It
runs apart from the receiver, as its own process, identity and state.
`DISCORD_ALERT_USER_ID` is explicitly pinned to the application owner,
`bitemyapp` (`869288104790458388`); it is not inferred from incoming events.
It sends **DMs** with Yuki's bot token, the same one the receiver holds, never
security reports to the public notifications channel. It reports:

- Bot/tunnel inactivity, failed loopback health/readiness checks and automatic
  restarts.
- Rejected webhooks, denied egress, SSH authentication failures/successes and
  sudo activity. Successful SSH logins from `lanNetworks` prefixes are not
  reported; failures from them still are. Loopback logins are always reported,
  because a Cloudflare connector forwarding SSH arrives from loopback, as are
  origins sshd logs as host names. IPv6 LAN peers have global addresses: list the
  delegated prefix too if they connect over IPv6, and expect reports to resume
  if the ISP changes it.
- Catch-up/dispatch errors and unresolved Discord sends.
- Failed, refused or rolled-back deployments.
- Less than 512 MiB or 5% free space on the state filesystem.
- Journal coverage failures, retention gaps and collection backlogs.

Private atomic state under `/var/lib/sekka-discord-monitor` preserves alert
deduplication, retries and Discord rate-limit waits. Incident transitions are
sent promptly; ongoing observations are aggregated with a 15-minute cooldown.
Recovery checks send `RECOVERED`; security observations become `QUIET` after
five minutes without new observations, explicitly **not** proof of remediation.
Pending uncertain sends use a stable nonce and bounded DM-history reconciliation.
If the history window cannot establish safety, the monitor retains the alert
and reports the problem locally instead of blindly reposting.

Each tick reads at most 1 MiB/1,000 journal records, persists a cursor, and
catches up across ticks. DMs contain fixed summaries and counts, no raw journal
messages, request bodies, usernames, addresses, commands or credentials; mentions
are disabled. Local journal inspection supplies incident detail.

```sh
systemctl status sekka-discord sekka-discord-tunnel
systemctl list-timers sekka-discord-monitor.timer
sudo journalctl -u sekka-discord -u sekka-discord-tunnel -u sekka-discord-monitor
sudo systemctl start sekka-discord-monitor.service
```

The packaged `sekka-discord-monitor --smoke` sends a labelled real verification
DM and reads it back without changing monitoring state. Run it with the monitor
identity, its three configured environment variables, and its loaded credential,
not by making the root-owned source token readable to the operator account.
The bot's separate `smoke` command posts to the public notifications channel.
Neither smoke command certifies all monitoring checks.

Preserve `/var/lib/sekka-discord` during upgrades. Use SQLite's backup API for
live backups; copying only the main file while WAL writes are active loses data.
During ownership migration, stop the old writer, take the final backup, **close
both SQLite connections**, then set ownership before starting the new writer.
A Python connection context manager commits/rolls back but does not close the
connection; leaving root-owned WAL/SHM files open makes the new UID's database
read-only. Root-only pre-cutover backups, the retired user credentials/state,
and retired unit files are under `/var/backups/sekka-discord/`.
Read-only SQL diagnostics include `SELECT state, COUNT(*) FROM notifications
GROUP BY state;` and `SELECT source, delivery_id, notification_key FROM receipts;`.
The connector's metrics/readiness endpoint remains `127.0.0.1:20241`.

This is process isolation on a shared kernel, not a VM boundary or proof against
kernel exploits. The receiver and monitor can still send public IPv4 HTTPS and
must possess the bot token; a compromise can abuse that token's remaining Discord
permissions or exfiltrate to an external HTTPS service.

The monitor is separate from the receiver in process, identity and state, and
not in credential: both hold the one bot token. A compromised receiver could
therefore send the owner DMs that read like the monitor's, delete the DMs the
monitor has sent, and end their delivery altogether, for instance by taking the
bot out of the community server it shares with the owner, after which Discord
refuses the monitor's DMs and its ticks fail with nobody told. It could also
keep the monitor's journal reading behind by logging more than 1,000 records a
tick, which reaches the owner only as a repeated collection-backlog DM. A
second Discord application for the monitor would take the first three away; it
has not been created. Apart from a compromise, the monitor cannot deliver while
the host, monitor, network or Discord itself is unavailable. An off-host
dead-man/uptime check is needed to cover that failure class. Journal access
does not constitute a complete host intrusion detection system. Release
publication remains inhibited and unchanged.

Hardening verification on 2026-11-05:

- Local and workstation package builds passed 39 Rust and 30 Python monitor tests.
- A real sandboxed probe denied operator-home/credential access, Docker/Nix/systemd
  sockets, host SSH/LLM ports, LAN/metadata destinations, IPv6 and system writes,
  while real Discord and public GitHub HTTPS requests succeeded.
- The first migration hit the open SQLite-backup ownership issue described above
  and automatically restored the old service after about 20 seconds. The corrected
  cutover took 96 ms; 20 ms health sampling observed three failed samples spanning
  41 ms. An overlapping hardened connector kept the tunnel connected. GitHub's
  delivery history showed no failed deliveries in the migration window.
- An unsigned request declaring a 1 MiB body received 401 before sending its body
  in 0.21 ms. Public signed ping `779efccd-ee90-4398-a65b-be58cce3f878` and its replay
  both received 202, with one durable receipt. Public root and `/healthz` stayed 404.
- Genuine post-cutover GitHub push `2de3abac-d8e3-11f1-8bbb-04f6d789f28b` received
  202 and reached Discord as `1567789595712823297`, verified by read-back.
  SQLite passed `PRAGMA integrity_check`.
- Verification DM `1567788208085934213`, observed denied-egress/SSH alert
  `1567789450443096117`, webhook-rejection alert `1567790214435446835`, and subsequent
  quiet transitions were read back from the owner's DM. A transient journal backlog
  was reported, caught up, and recovered without resetting its cursor.
- Bot and connector were active with zero automatic restarts after the successful
  cutover; the independent timer completed successful ticks. The persistent boot
  generation is registered, but no host reboot or VM escape test was performed.

## Build and check

Sekka's PipeWire service uses `sekka-pipewire-daemon` and `sekka-wireplumber`
(`nix/overlays/pipewire.nix`, wired by `modules/pipewire-fixes.nix`), with the
X11 bell disconnect fix in `nix/patches/pipewire-x11-bell-disconnect.patch` and
the ALSA Card Profile Auto-Mute fix in
`nix/patches/pipewire-acp-lineout-auto-mute.patch`. Xlib can report a lost
display more than once during logout; the bell fix makes removal of the bell
module's event source idempotent, including display teardown, so the audio
daemon survives when Xwayland exits. The ACP patch disables ALSA's `Auto-Mute
Mode` in `analog-output-lineout.conf` (matching `analog-output-speaker.conf`)
so selecting Rear Line Out is not silenced in hardware when front-panel
headphones are also plugged in, and restores `Auto-Mute Mode` (`Line Out+Speaker`
or `Enabled`) in `analog-output-headphones.conf` and
`analog-output-headphones-2.conf` so switching back to either headphone jack
keeps rear outputs isolated even on cards with shared `Headphone+LO` switches or
generic `Line Out` controls. `sekka-wireplumber` links WirePlumber against
`sekka-pipewire-daemon` so `libspa-alsa` loads the patched ACP mixer paths at
runtime. Applications retain the upstream PipeWire client libraries; this does
not rebuild their dependencies. Standalone Aizome and Tatami flake modules do
not import `modules/pipewire-fixes.nix` and keep upstream NixOS defaults unless
paired with Sekka's module. Retire each hunk of
`pipewire-acp-lineout-auto-mute.patch` independently once upstream PipeWire
handles `Auto-Mute Mode` in that corresponding path (`analog-output-lineout.conf`,
`analog-output-headphones.conf`, or `analog-output-headphones-2.conf`), and drop
the patch file only once all three paths are handled upstream (each path's
negative control in `checks.x86_64-linux.pipewire-lineout-auto-mute` fails on
the Nixpkgs bump that lands it). `checks.x86_64-linux.pipewire-x11-disconnect` exercises the
real daemon with a private Xvfb server, including graceful server exit, abrupt
server exit, and daemon-first shutdown. `checks.x86_64-linux.pipewire-lineout-auto-mute`
verifies the patched ACP diffs and negative controls, `sekka-wireplumber`'s
closure isolation and ELF linkage, and a live SPA loader probe resolving
`libspa-alsa.so` from `sekka-pipewire-daemon`. `pipewire-packages` checks
service selection and `environment.systemPackages` deduplication across live
and installed desktop configurations. These component checks do not replace
testing session changes or physical ALSA audio routing round-trips (Line Out ->
Headphones -> Line Out with front headphones plugged/unplugged) on affected
hardware.

Sekka and the standalone Aizome and Tatami modules install a WirePlumber
profile rule for the Audeze Maxwell dongle with USB ID `3329:4b29`.
Both playback endpoints are stereo. The stock gaming-headset profile
uses the Game mixer for both sliders. The override in
`nix/audeze-maxwell.nix` gives Chat its own mixer path, so Chat controls
PCM 0 and Game controls PCM 1. The `audeze-maxwell` flake check verifies
the packaged mappings and their volume and mute controls.

Use x86_64 Linux with Nix and flakes enabled. The full image includes several desktops and an application cache: allow substantial disk space (a dedicated builder with at least 250 GiB free and 32 GiB RAM is a useful starting point). Component builds are much smaller. Never run installer storage tests against host disks.

Run the commands below from the repository root unless a different working directory is specified.

```sh
nix develop
nix flake check --no-build --no-update-lock-file
nix build .#genkan .#tatami .#displays .#network .#bluetooth .#sound .#activity .#yukimi .#tools
nix build .#checks.x86_64-linux.storage
nix flake check --no-update-lock-file
nix build .#iso --no-update-lock-file --out-link result-iso
```

The ISO is under `result-iso/iso/`. `nix build .#installed-lock` exposes the lock shipped to the installed machine. `nix fmt` formats Nix files supplied to it.

### Aizome media defaults

Aizome's audio/video MIME defaults come from Utsushi's desktop entry, so
adding a supported format cannot leave it assigned to another player by
accident. `nix build .#checks.x86_64-linux.aizome-media-defaults` compares the
live and standalone Aizome module's generated list, resolves every advertised
format with isolated XDG directories, checks user overrides and another
desktop's defaults, and dispatches video/music paths through `xdg-open` to
test launch recorders. It is a configuration and dispatch check, not playback
or ISO qualification.

### Googlebook live media

Googlebook image construction is temporarily disabled in the root flake.
The `iso-googlebook` package, `nixosConfigurations.googlebook`, and
`checks.x86_64-linux.googlebook-iso` are not exposed, so ordinary builds and
CI no longer evaluate that system or construct its fixture ISO. The module,
kernel and image builders and component test sources remain for re-enabling those
outputs together later. `.#iso` remains the PC image.

The retained implementation builds experimental x86_64 Depthcharge USB media.
The Googlebook configuration reuses the live Aizome system, includes the
coreboot table/framebuffer modules in the initramfs, and omits Genkan, prebuilt
installed systems, the application cache and PC boot-menu specialisations.
Genkan only installs UEFI/BIOS systems; adding Googlebook installation is
separate work and must not be inferred from live-media support.

`nix/googlebook-kernel.nix` uses the locked Nixpkgs `mkdepthcharge` to package
the live kernel, its exact initramfs and `init=`/kernel parameters as an x86
vboot zImage. Its public developer-key signature requires unlocked firmware
that permits external developer boot. It does not bypass firmware policy.
The initramfs address and decompression reservation are set by mkdepthcharge;
KASLR remains enabled. Builds reject payloads exceeding the modern x86
Depthcharge 512 MiB kernel buffer.

`nix/googlebook-iso.nix` retains the mandatory compressed-store verification,
then appends a ChromeOS-kernel-type GPT partition to the ISO9660 filesystem.
The type name comes from vboot's format, not the operating system being booted:
current Googlebook Depthcharge supports this alongside Android boot images.
Unlike the PC isohybrid layout, the partitions do not overlap. The builder
normalizes xorriso's 248-entry GPT to the 128 entries vboot requires, sets the
kernel's priority to 15 and successful bit (so live boots never exhaust a retry
counter), then runs Google's `vb2api_load_kernel` host test in developer mode
against the finished image. Failure fails the build; its log is retained under
`result-googlebook/nix-support/googlebook-vboot.log`.

The retained `nix/googlebook-iso-test.nix` component check builds a small ISO
through the same builder with a real Linux kernel and fixture initramfs,
checks both GPT CRCs, partition
geometry, the partition-relative ISO label, embedded initramfs bytes and x86
boot parameters. Google's loader must accept it even when the backing file is
extended to represent a larger USB drive, and reject the ordinary ISO, a
disabled kernel partition and a corrupted signed payload. Locked mode must
reject the developer-signed image. It also checks that
the Googlebook configuration excludes Genkan while PC media retain it.

These are format and signature checks, not a firmware boot or desktop test.
ASUS Googlebook hardware validation remains outstanding. Before claiming
support, record the exact model/firmware, image hash, external-boot result,
initramfs/store mount, Aizome session and device functionality. Generic QEMU
UEFI/BIOS boot cannot validate the Depthcharge path. This target does not
change nightly publication or certify an installable release.

Format references: Google's [Depthcharge x86 boot path](https://chromium.googlesource.com/chromiumos/platform/depthcharge/+/4c941ba895a7df6e7e8ea7a4e1db820d55338d9b/src/arch/x86/boot.c),
[kernel buffer limits](https://chromium.googlesource.com/chromiumos/platform/depthcharge/+/4c941ba895a7df6e7e8ea7a4e1db820d55338d9b/src/image/Kconfig),
and [vboot GPT validation](https://chromium.googlesource.com/chromiumos/platform/vboot_reference/+/72043688a9842a31a92e4829fe71ee94c4939fc8/firmware/lib/cgptlib/cgptlib_internal.c).

### Component development

The [migration record](docs/migration.md) explains retained work, exclusions,
compatibility tags and the limits of the migration validation. To exercise the
generated installed flake directly, build the fixture and run the template test:

```sh
cargo build --locked --manifest-path installer/genkan/tests/vm-fixture/Cargo.toml --target-dir .work/fixture-target
python3 tests/check_installed_template.py
python3 -m unittest discover -s tests -p test_release.py
```

The installed lock's root names only the inputs in `templates/flake.nix.in`.
Dependencies used only through Sekka, such as Superluminal, stay nested beneath Sekka;
adding one to the installed root makes Genkan reject every installation before
disk writes. `checks.x86_64-linux.template-lock` runs the real backend parser.
Genkan also seeds the selected time zone before the target's first activation.
Aizome preserves that initial zone while keeping Settings free to change it;
the VM fixture checks the installed zone after disk-only boot.
`check_installed_template.py` also evaluates Aizome, Aizome/Tatami and all-desktop
targets without changing the lock; `CALAMARES_FIXTURE` can select a packaged
`calamares-vm-fixture` instead of the local debug build.

For focused Rust work, run Cargo inside the development shell:

```sh
cargo test --locked --manifest-path installer/genkan/rust/Cargo.toml
cargo test --locked --manifest-path installer/genkan/ui/Cargo.toml
cargo test --locked --manifest-path desktop/tatami/tool/Cargo.toml
cargo test --locked --manifest-path desktop/tatami/displays/Cargo.toml
cargo test --locked --manifest-path desktop/tatami/network/Cargo.toml
cargo test --locked --manifest-path desktop/tatami/bluetooth/Cargo.toml
cargo test --locked --manifest-path desktop/tatami/sound/Cargo.toml
cargo test --locked --manifest-path desktop/tatami/activity/Cargo.toml
cargo test --locked --manifest-path apps/yukimi/Cargo.toml
cargo test --locked --manifest-path apps/kakehashi/Cargo.toml
cargo test --locked --manifest-path rust/Cargo.toml
```

Do not merge unrelated Cargo workspaces or broaden package source filters as part of routine edits. Preserve Genkan, Yukimi and Kakehashi's unprivileged GUI/privileged helper boundaries. Keep slow I/O off the interface thread.

Before changing code that keeps state across events, look it up in the
[implicit state machine catalog](docs/implicit-state-machines.md). Its index
lists every machine found by an audit of every in-scope first-party file at
`8e0acbe5`, and the machines rated High have entries with their states,
transitions and hazards. Its suspected bugs on High machines were reproduced
with tests ([suspected bugs](docs/implicit-state-machines/reproductions.md));
the rest are leads. When a change reifies, removes or reshapes a machine,
update its follow-up status in the index, and its entry if it has one. Reify
a machine as hand-written
typestate, following the design rules in the
[state-machine crate evaluation](docs/state-machine-crates.md): states hold only
their own data and borrow the shared context, instance checks take a proof
value, and the typed transitions are the only way to change state.

The retained VM tooling is available through `nix build .#tools`. Run `result/bin/respin-tools qemu-test --help` for its firmware, storage, desktop, and application options. The Genkan fixture now builds from `installer/genkan/tests/vm-fixture`, not a remote installer revision. The rootless builder's static guest tools require the Rust musl target. The older reports in `TESTING.md`, `installer/genkan/RUST-TESTING.md`, and `docs/test-results/` describe their named predecessor revisions only.

BIOS fixtures keep PCI memory windows below 4 GiB with SeaBIOS's
`opt/org.seabios/pci64=0` setting. SeaBIOS 1.17 otherwise moves the NVMe
controller above that limit in an 8 GiB guest and cannot read the boot disk.
UEFI fixtures retain their normal firmware allocation.

Genkan refuses BIOS installation to disks with logical sectors other than
512 bytes during discovery and every pre-write revalidation. GRUB's BIOS
bootstrap encodes its next-stage location in 512-byte units, so a native
4 KiB BIOS read can miss the installed core image even after `grub-install`
reports success. UEFI and 512e disks remain supported. The storage VM check
exercises discovery and revalidation on disposable 4Kn and 512e disks.

Before publishing an installable image, exercise the exact image through a disposable UEFI and BIOS install, disk-only reboot, desktop login, and Yukimi configuration/update checks. Record the ISO checksum, source revision, results and outstanding hardware limitations. Passing component tests alone is insufficient evidence of an end-to-end installation.

Genkan no longer hashes the entire live store before evaluation or the prepared
system's runtime closure after building. Those mandatory scans made preparation
too slow; content verification may return later as an optional feature. Live
media, disk identity, filesystem support, configuration, pinned-lock and size
checks remain, as do the existing build and page-cache warming steps. Nix still
checks copied contents: corruption can now be detected during copying after
the target has been erased, rather than during preparation.

The public `iso` package verifies the actual compressed store before
packing it into the ISO. `nix/verified-iso.nix` extends the upstream builder's
squashfs command; `nix/verify-squashfs.nix` extracts it into a disposable local
store, compares its registration with the build's closure manifest and checks
every registered NAR hash. This runs inside the image derivation, so building
an ISO cannot skip it by omitting `flake check`. Allow temporary space for an
additional unpacked store. The upstream raw `nixosConfigurations.installer`
image is an implementation input; build and publish `.#iso`.

```sh
nix build .#genkan.helper .#checks.x86_64-linux.genkan-preflight \
  .#iso-checks.store-integrity --no-update-lock-file
```

The preflight regression uses the packaged helper and Determinate Nix in a
disposable VM. Unrelated corrupt or missing registered paths must not prevent
preparation from reaching configuration. The missing-template and changed-disk
guards still refuse confirmed requests and preserve the entire 40 GiB target
byte-for-byte. A real Nix copy still rejects the corrupted contents. The image
regression builds a small ISO through the same mandatory gate and rejects
changed contents, executable bits, symlinks,
missing directories/paths and altered registration. Neither check certifies
a complete release image or physical hardware.

Build-time verification cannot guarantee against RAM faults, media changes or
later I/O failures. Keep Nix's copy-time checks enabled; deferred installations
still obtain unavailable downloads after formatting and can encounter network
or build failures at that point. After a failed download Genkan runs the build
again, keeping what it already fetched; its last run builds from source what
still fails to download (`--fallback`). A failed build is not retried. The
deferred route builds the system on the target, with its temporary build
directories in the target's `/nix/var/nix/builds`, so neither the complete
system nor a large local build need fit in physical RAM, but it does not
eliminate the RAM and temporary live-store space needed to evaluate the
configuration first. Do not describe the deferred route as immune to memory
exhaustion, or focused VM results as physical-hardware or full-release
qualification. The
[installer incident](docs/incidents/2026-10-24-installer-hash-mismatch-after-erase.md)
records the failure that led to this boundary and its memory-pressure tests.

The ISO embeds a prebuilt system and precache path list for every desktop
offered by Genkan, including default Aizome, and one more prebuilt system with
all of those desktops together. Choosing several desktops brings packages no
single desktop has: `calamares-session-env`, and Aizome's patched IBus frontend
when GNOME is also chosen. Without that system an installation compiled them:
for one choosing Aizome and GNOME, Genkan expected to fetch 1434 MiB
(unpacked), most of it rustc and cargo; with it, 16 MiB
([record](docs/test-results/several-desktops-media.json)). The cache's
`installed-systems` uses the same reference list. `nix build .#iso-checks.desktop-references`
compares that evaluated list with the actual GUI's `Desktop::ALL` inventory
and checks that each reference system and path list is included in the ISO
configuration. This is a packaging check; qualification still boots and
installs the resulting ISO.

Use the repository's [ISO qualification skill](.agents/skills/sekka-iso-qualification/SKILL.md)
for the complete workstation procedure. It routes agents through live-media,
storage, greeter, Aizome, Tatami and update checks with a per-feature evidence
ledger, plus the fix/rebuild/retest and publication gates. The retained fixture
harness changes installer settings, so the skill also includes a direct QEMU
path for an unmodified graphical installation and disk-only boot.

The live image's copy-to-RAM path checks available memory against the media size
plus 4 GiB for the desktop and installer. It keeps the original media mounted
until the copy is complete and preserves it on copy failure. A fallback boots
from the media, and Genkan warns when it opens to keep the USB drive or DVD
connected. `nix build .#iso-checks.copytoram` tests insufficient
memory, a real read error, and a successful switch to RAM in a disposable VM;
`nix build .#iso-checks.copytoram-initrd` separately unpacks the
actual installer initrd and runs its copy-to-RAM entrypoint and runtime tools
inside that filesystem. Initrd generation does not follow references inside
shell scripts, so both the helper and its runtime inputs must be included.
The exact ISO still needs both low-memory and successful copy-to-RAM boot tests.
Genkan accepts a RAM-backed `/iso` only after a `copytoram` boot with the
read-only squashfs store mounted from `/iso/nix-store.squashfs`; temporary
root and NixOS checks still apply. `nix build .#checks.x86_64-linux.genkan-live-media`
exercises this guard against real ISO, tmpfs and squashfs mounts in disposable
VMs, including unrelated media and installed-root refusals.

Tatami supplies mpv with system defaults that decode on the GPU where mpv's
whitelist finds a decoder (`hwdec=auto-safe`: NVDEC, then VA-API) and in
software elsewhere, prefer OpenGL and permit its software renderer, so recorded
videos also play on a VM without 3D acceleration or a video decoder. Output
stays gpu-next; `docs/performance/media.md` says why not `dmabuf-wayland`.
User `mpv.conf` and command-line preferences override those defaults.
`nix build .#checks.x86_64-linux.mpv-software` plays moving video to completion
in an Aizome VM using the shipped config, checks that it fell back to software
decoding there, and checks both override routes.
This component test does not replace playback through the exact ISO's normal UI.

### Aizome and IBus

A fresh Aizome session inherits `services.xserver.xkb` through the session's
`XKB_DEFAULT_LAYOUT`, `XKB_DEFAULT_MODEL`, `XKB_DEFAULT_VARIANT` and
`XKB_DEFAULT_OPTIONS`. Missing settings fields use these defaults; explicit
user settings, including empty variants/options and a saved US layout, keep
priority. The user's Aizome environment file can override the system defaults.
Per-keyboard profiles still replace only modifier/Compose options, preserving
the shared layout and layout-switching options. The greeter continues to use
its explicit system keyboard configuration.

Per-keyboard customization is opt-in through Settei's Keyboard → Set Up…;
connecting a keyboard or receiver does not post a setup notification. The
shell drops the retired offers from carried notification history, including
the previous shell's final handoff during replacement. New devices inherit
the shared settings. Profile lookup prefers exact name and vendor/product
ID, then a single profile for that ID, so composite devices such as the
Topre REALFORCE R4H and its “Keyboard” interface use the same saved keys.
Missing/zero IDs and ambiguous IDs have no fallback. Existing name-specific
profiles retain priority, and Settei edits the same profile typing resolves.

`cargo test --locked --manifest-path desktop/aizome/Cargo.toml -p aizome-config`
checks missing/partial settings, explicit overrides and per-keyboard options
with isolated subprocess environments. `nix build .#checks.x86_64-linux.aizome-login`
uses a UK keyboard for the greeter password and fresh session, comparing
physical-key punctuation in actual Foot while background jobs saturate the
VM's CPUs. These component checks do not replace exact-ISO keyboard testing.

When GNOME is coinstalled, its IBus dependency also needs a Wayland frontend
inside Aizome. `installer/genkan/rust/system/input-method.nix` starts that
frontend with `aizome-session.target`; GNOME keeps its own IBus service and
Xfce keeps the legacy frontend. Only Aizome's frontend package is patched;
the distribution daemon, engines and GTK/Qt modules remain unchanged. An
explicit custom IBus panel remains under the user's own integration.
Aizome's GTK/Qt input modules use Wayland only within its session environment.
The policy check compares the global GTK input-module variable with a
GNOME-only configuration: newer NixOS leaves it unset, and Aizome must
preserve that upstream choice outside its own session.

The Aizome dconf profile defaults `org.freedesktop.ibus.general`'s
`use-system-keyboard-layout` to true. Its actual dconf path is
`/desktop/ibus/general/use-system-keyboard-layout`, **not** the schema ID
converted into a path. Aizome owns ordinary XKB layouts; IBus still handles
engine composition. With the backport, keys an engine does not consume reach
applications as key events instead of unsolicited text commits. This also
preserves application shortcuts without modifiers. The default is unlocked:
a user's explicit preference wins. No startup script writes the shared user
database, and GNOME/Xfce do not inherit this Aizome profile default.

The Chrome failure is reproducible by focusing a webpage input, opening a
new tab with Ctrl+T, closing it with Ctrl+W, and typing. Letters disappear
until a non-text key such as Shift is pressed. Protocol traces show text
reaching Chrome immediately; this is not queued input or compositor latency.
Chromium's browser-shortcut suppression discards character events until a
fresh keydown, while its single-character IME commit path can produce a
character without that keydown
([browser suppression](https://github.com/chromium/chromium/blob/155.0.8059.84/content/browser/renderer_host/render_widget_host_impl.cc#L1819-L1880),
[IME commit path](https://github.com/chromium/chromium/blob/155.0.8059.84/ui/base/ime/linux/input_method_auralinux.cc#L467-L499),
[related IBus report](https://github.com/ibus/ibus/issues/2855)). The traces and
source support this mechanism; the browser's internal flag was not inspected
with a debugger. Preserving ordinary key events fixes the reproduced failure
without disabling IME composition or injecting fake recovery keys.

The patch series in `nix/patches/` applies to pinned IBus 1.5.34 in this order:

| Patch | Upstream provenance and purpose |
| --- | --- |
| `ibus-wayland-forward-keycode.patch` | Physical-keycode subset of [58b74bd76d79](https://github.com/ibus/ibus/commit/58b74bd76d79bfb909eb011f5f444f474a9415c1); preserves Hangul's forwarded Space, digits and Enter through input-method-v2. |
| `ibus-wayland-serial.patch` | [a8ff75597150](https://github.com/ibus/ibus/commit/a8ff755971509f09e1d0ea52a10be1bfc13af39b); resets the commit counter only for a new input-method interface, not unrelated globals such as a newly connected display. |
| `ibus-wayland-system-keymap-dependencies.patch` | [18d8e37e112a](https://github.com/ibus/ibus/commit/18d8e37e112a155f3f80d36e4d6a845cc2e23bd8) guards removed seats; [a32d034f27c5](https://github.com/ibus/ibus/commit/a32d034f27c5f89813405e0a0f780b851b2cf893) bounds modifier-mask shifts; [ad28e5e42f4c](https://github.com/ibus/ibus/commit/ad28e5e42f4c89a4cbf546660db858f7ddd130b6) releases old resources. These are prerequisites for the keymap refactor, retained without functional changes. |
| `ibus-wayland-system-keymap.patch` | [cbaffca21e9e](https://github.com/ibus/ibus/commit/cbaffca21e9e9b61d081742058a9a6642b8d3bb4) separates compositor and engine keymaps; [6796a3dcd8e6](https://github.com/ibus/ibus/commit/6796a3dcd8e6d815bda838f7f2cb153e89f79b66) implements system-keymap/key-event forwarding; [ce066c8d9b17](https://github.com/ibus/ibus/commit/ce066c8d9b17f086cba3159eafbc4f7a92f93807) connects the existing preference to the Wayland frontend. |

Do not replace this series with **1.5.35-rc1 solely because it contains those
commits**. In the October 27, 2026 isolated tests with Chrome 155.0.8059.84,
the installed frontend failed 20/20 tab-return trials. Both the narrow
backport and 1.5.35-rc1 with the setting enabled passed 20/20, but the latter
corrupted Hangul 1.5.5's forwarded keys: Space became `n`, Enter became `t`,
and `1` disappeared. Its forwarding path subtracts eight from the supplied
physical evdev keycode. The existing adapted physical-keycode patch preserves
that code. Upgrading alone with the upstream default setting still failed
20/20 Chrome trials. The narrow series retains both previous fixes and avoids
the later forwarding/latch changes responsible for this observed regression.

Regression checks:

```sh
nix build .#checks.x86_64-linux.aizome-ibus-policy{,-alone,-coexist,-gnome,-xfce,-disabled,-custom,-without-aizome,-plasma,-hyprland,-tatami} \
  .#checks.x86_64-linux.ibus-wayland-serial \
  .#checks.x86_64-linux.aizome-ibus --no-update-lock-file
```

The policy check covers desktop combinations, disabled IBus and custom panels,
including the scope of the dconf default; one `aizome-ibus-policy-*` check per
system evaluates its complete system derivations, separately so that CI
evaluates them in parallel.
The serial check compiles the actual registry callback before and after its
patch; its negative control must reproduce the unrelated-global serial reset.
The component VM exercises real Hangul preedit, editing, spaces, digits and
Enter in Sumi, GTK and native-Wayland Google Chrome, then switches between
Aizome, Xfce and GNOME with a lingering user manager. The Chrome probe observes
a local textarea and contenteditable using CDP, but sends tested keys through
Aizome's input path. It checks both held and released Ctrl during tab cycling,
ordinary DOM keydowns, the user's ability to override and reset the default,
and composition after a tab cycle. It records whether disabling the option
reproduces lost text and Shift recovery; a future browser may fix that control.
The VM also verifies frontend failure/restart and normal logout behavior.
These are component tests, not ISO or physical docking qualification.

Known limits: keycode-zero synthetic keysyms remain unsupported. Sekka's
all-desktop configuration adds no IBus engines, so it offers the built-in
XKB/simple engines. The component test explicitly adds Hangul 1.5.5; it does
not establish support for arbitrary user-installed engines. Before adding an
engine, inspect its forwarding semantics and test native, GTK and browser
composition. Separately, changing the compositor layout while IBus is already
running can leave its virtual-keyboard path using the previous keymap. This
was reproduced with both the installed frontend and the narrow backport;
the no-IBus control updated correctly. US/German layouts and Compose configured
at session start passed isolated tests. Live keymap propagation is a separate
remaining integration issue, not fixed by this Chrome backport.

**Returning to vanilla IBus:**

1. On a Nixpkgs update, confirm the pinned source contains all the fixes above
   or documented equivalents, and check the physical-keycode units against
   the installed engines. The existence of a newer version or the original
   forward-key commit is insufficient; 1.5.35-rc1 is the known counterexample.
2. On a development branch, replace the `frontend` override in
   `input-method.nix` with `pkgs.ibus` and run the checks above using that exact
   package. Require Chrome tab-return typing and Hangul preedit, editing,
   spaces, digits and Enter to pass together, including desktop switches.
   Retain serial coverage, adapting the before/after harness when its patch
   is no longer applied. Check display changes and live layout propagation
   separately; do not claim those limitations are solved by the upgrade.
3. Once the vanilla package passes, delete the obsolete patch files and the
   override, update the provenance/validation record here, and retain the
   regression tests. Aizome still needs its frontend service and session
   environment. Keep the system-keyboard-layout policy unless a separate
   tested policy change replaces it: removing patches does not imply that
   upstream's false default has become appropriate for Aizome.

After activating a system containing this change, restarting
`aizome-ibus.service` replaces its frontend without restarting the compositor
or closing applications. An explicit false user preference remains false;
`DCONF_PROFILE=aizome dconf reset /desktop/ibus/general/use-system-keyboard-layout`
returns it to the session default. A system-generation rollback restores the
previous package and profile defaults without undoing user preferences.

## Sources and installed-system updates

The catalog's `installer/genkan/rust/src/keyring.nix` supplies the Chromium
and Electron keyring launchers, both for installed packages and the ISO's
application cache. Signal uses a profile-aware policy
(`installer/genkan/rust/src/signal-keyring.sh`) that reads only
`safeStorageBackend` from `config.json` and selects that backend before
Electron starts:

- Fresh profiles (and legacy plaintext `key`-only profiles) use
  `--password-store=gnome-libsecret` in every desktop, Plasma included, so
  Sekka never creates new `kwallet6`- or `basic_text`-pinned profiles.
- Existing profiles preserve their recorded backend (`gnome_libsecret`,
  `kwallet6`, `kwallet5`, `kwallet`, or `basic_text`) across desktops. The
  launcher never migrates keys or rewrites `config.json` or `sql/db.sqlite`.
- Explicit `--password-store` arguments win. `--user-data-dir=PATH` (matching
  Electron's switch parser) and `XDG_CONFIG_HOME` are respected; unknown
  backends, `encryptedKey` without `safeStorageBackend`, and malformed metadata
  are left to Signal.
- A D-Bus keyring is selected only when its service (`org.freedesktop.secrets`,
  `org.kde.kwalletd6`, `org.kde.kwalletd5`, or `org.kde.kwalletd`) responds on
  the session bus (activating it if needed), checked via `systemdMinimal`'s
  `busctl` with a 2-second timeout (adding zero extra systemd closure over
  `signal-desktop`, and no KWallet/Qt/KDE closure on non-Plasma systems). For
  `org.freedesktop.secrets`, the probe checks `org.freedesktop.Secret.Service`
  (`Collections` for recorded profiles, and an unlocked `default` collection for
  fresh profiles); for KWallet it probes `org.freedesktop.DBus.Peer.Ping`.
  Electron otherwise reports a forced `--password-store` as selected even when
  the daemon is absent, causing Signal's `getSQLKey` to throw "Can't decrypt
  database key" and show the generic error dialog with "Delete and Restart". For
  an existing recorded profile, leaving the flag unset routes Signal to its
  non-destructive backend-mismatch error instead; for a fresh profile, the
  launcher fails closed with a retryable error rather than letting Signal write
  a plaintext database key.

`nix build .#checks.x86_64-linux.signal-keyring` exercises the packaged
launcher, shellcheck cleanliness, closure bounds (no full `systemd`, `kwallet`,
Qt 6, KDE Frameworks, or Plasma), desktop entry substitution, hung-bus timeout,
failed activation, and every profile metadata edge case against private D-Bus
sessions.
`nix build .#checks.x86_64-linux.signal-startup` runs the real packaged
`signal-desktop` binary in a disposable NixOS VM with Sekka's patched
`gnome-keyring` (`nix/vm-keyring.nix`, `tests/vm_helpers.py`) and no KWallet
installed, verifying fresh `gnome_libsecret` (`v11`) initialization in Aizome,
cross-desktop reopening in KDE and Tatami, seamless migration of an existing
unwrapped Aizome plaintext-key profile to `gnome_libsecret`, safe
backend-mismatch handling for an unreachable
`kwallet6` profile, and zero coredumps. These are component and VM checks, not
ISO or physical-hardware qualification.

The root lock retains distinct base-system and application Nixpkgs inputs, plus Determinate Nix, FlakeHub CLI, AI applications, and upstream oh-my-pi. First-party code comes directly from this checkout.

The `omp` input tracks upstream oh-my-pi's `main` branch, including unreleased
changes. The nightly's existing `nix flake update` advances its locked revision;
a release-tag URL would remain on that release. To update only this input, run
`nix flake update omp`. The nightly publishes the resulting lock only after its
checks and cache gates pass; installed systems continue to follow `sekka/omp`.

Plasma Login Manager's generic X11 startup script bypasses NixOS's session
wrapper. Xfce can then run while `graphical-session.target` remains inactive,
preventing portal activation. Sekka's default package sets the upstream CMake
`SESSION_COMMAND` to a parent around NixOS's wrapper, retaining its environment
setup and explicitly stopping both graphical targets on exit. This ends portals
before the X server closes, even when the user manager lingers. Wayland startup
and the X server command remain unchanged. An explicitly selected custom Plasma
Login package overrides this default and must provide its own X11 integration.
The XApp portal unit also follows `graphical-session.target`, like the GTK
backend, so it stops before X closes rather than failing on a stale display.
`checks.x86_64-linux.plasma-login-session` uses normal password login and Xfce
logout with a lingering user manager, checks real Settings portal calls and
clean teardown, then selects Plasma Wayland through the greeter. The original
package is both the failing control and an ordinary-priority custom-package
override check. This component test does not qualify an ISO.

Plasma Login's frontend also loads shipped defaults and packaged fragments
before administrator fragments, with the primary `/etc/plasmalogin.conf`
retaining highest priority. This lets Genkan's chosen default session override
the shipped Plasma default. `checks.x86_64-linux.plasma-login-config` compiles
the actual package's config loader against pinned KConfig and checks missing
files, fallback, fragment ordering, custom values and primary-file precedence;
the original loader reproduces the wrong default. The session VM checks fresh
Xfce preselection and logs in without changing it, then exercises a manual
Plasma selection. Custom Plasma Login packages must also supply this fix if
they use the affected upstream frontend.

With several desktops installed, `calamares-session-env.service` records the
user manager's initial environment, including custom variables. The login
screen's PAM hook restores that baseline before another desktop starts. The
snapshot service stays active after saving and does not restart on activation:
otherwise a switch or rollback in Tatami overwrites the baseline with its
`XDG_MENU_PREFIX=hyprland-`, breaking the next Xfce applications menu.
`nix build .#checks.x86_64-linux.session-environment` exercises real GDM password
login, activation and rollback in Tatami, Xfce's menu, and subsequent Wayland
sessions with one lingering manager; the original unit is its failing control.
The activation cases first observe natural retirement of GDM's previous greeter
and its runtime directory. A visible desktop can precede that delayed teardown;
activating while its GNOME targets stop can fail with a conflicting transaction.
The check covers activation in a settled session, retains every zero-exit-status
assertion, and does not certify activation concurrent with another session's
logout. It neither stops the greeter nor retries a failed activation.
After upgrading from the old inactive unit, start a new user manager, normally
by rebooting. Activation can start that old inactive unit in the current
desktop, and the fix does not repair an already contaminated snapshot. Manually
restarting the snapshot service during a desktop still replaces it and is not
a reset operation. Restart the user manager after ending its sessions instead.

ChatGPT Desktop 26.1013.40934 copies `codex-app-tools` from the Nix store
into `~/.config/Codex/executor-plugins` with Node's `fs.cp`, preserving
read-only directories and files. Refreshing that copy fails with `EACCES`
while unlinking its launcher or rewriting `.mcp.json`, and the local Work
executor retries indefinitely. On gainzymede, after successful authentication,
the window stayed blank; with the repair the executor connected on its first
attempt and the welcome questionnaire rendered on the same account.

`nix/ai-packages.nix` applies `nix/chatgpt/` to that package alone. Both the
catalog module (including existing installed flakes) and the installation
media's catalog resolution use it; `packages.chatgpt` exposes the same build.
The helper makes the destination writable before and after copying, repairing
copies left by the old package, preserving executable bits and leaving symlink
targets alone. It serializes overlapping copies and leaves `.mcp.json` for the
caller to generate, so another refresh cannot make that file read-only during
a write. The ASAR patch preserves byte offsets and fails unless exactly
one expected copy call matches. It recognizes both the original executor copy
and the refreshed upstream package's directory/chmod repair, replacing either
with Sekka's serialized, manifest-preserving helper. Upstream's repair alone
still copies the read-only manifest during overlapping refreshes. Review the
patch when updating the app, and remove it when upstream covers these cases.

```sh
nix build .#chatgpt .#checks.x86_64-linux.chatgpt-plugins --no-update-lock-file
```

The regression check calls the packaged app's actual executor-copy function
with read-only fixture files, including fresh, repeated, concurrent and already-broken
copies; the original `fs.cp` is its failing control. It also checks the generated
manifest, launcher permissions and symlink isolation. This is a component
check; it does not sign in, build an ISO or install a VM. The successful
authenticated launch on gainzymede is separate physical-machine evidence.
The app's existing downloaded-runtime patcher also raced its first executable
validation on this machine; a subsequent runtime download passed validation.
That independent startup race is not repaired by the plugin-copy change.

XApp's Settings portal 1.1.3 can crash during Xfce login when an application
activates the portal before the settings daemon sends its theme and font.
Its synchronous GTK theme notification constructs a style context; reading
the new font invalidates that context before GTK has initialized its CSS node.
`nix/overlays/xapp.nix` carries a local source patch that coalesces the theme
notification at GLib idle priority, after the pending settings events. It
preserves Settings reads and change signals, without delaying portal startup.
`modules/portal-fixes.nix` applies it to installed desktops and to the live
media. Every live boot entry runs Aizome, the software one included, so the
media carry Xfce and the portal only in their prebuilt installed systems.
Review the patch when updating XApp; remove it when upstream handles this case
correctly.

`nix build .#checks.x86_64-linux.xapp-settings .#checks.x86_64-linux.xapp-packages`
checks the real backend under private X and D-Bus sessions. The original
package must crash for the same theme/font batch; the patched package must
read two distinct accent colors and emit their change notifications. Package
selection assertions cover installed Xfce and the media's prebuilt Xfce and
every-desktop systems, which must select the patched portal and no other XApp
package, and every live boot entry, where any XApp portal must be the patched
one. This is component evidence, not ISO qualification.

Avahi's PID file is visible before its normal SIGHUP handler is installed.
An openresolv notification in that interval kills the daemon and leaves a PID
file that can also prevent the next activation. `nix/overlays/avahi.nix` applies
`nix/patches/avahi-startup-sighup.patch`: ignore HUP during that interval. The
real handler is installed before the initial resolver, host and service reads,
and later HUPs retain their normal reload behavior. `modules/avahi-fixes.nix`
selects the patched service package for live media and installed desktop choices;
clients retain the unchanged upstream libraries.

`nix build .#checks.x86_64-linux.avahi-startup .#checks.x86_64-linux.avahi-packages`
checks the actual original and patched packages. The startup check uses private
user, mount, PID and network namespaces and requires unprivileged user namespaces.
GDB pauses at the real PID-file creation return, then injects HUP: the original
must die and retain its PID file; the patched daemon must start, reload on a
later HUP, and shut down cleanly. An original-package control without early HUP
must also work. There are no sleeps, host services or injected signal handlers.
The namespace harness disables D-Bus and privilege dropping; the full
`session-environment` VM still checks real service activation. The package
check covers live boot configurations and prebuilt installed systems.
These are component checks, not ISO qualification. When upstream fixes this
window, review and remove the patch and its failing control together.

Aquamarine 0.16.0 includes its upstream null-connector teardown fix
[`fc77bd58`](https://github.com/hyprwm/aquamarine/commit/fc77bd58a2c9ef6d0760a7c9c3b7b6670f956f28),
so with Sekka's own lock `nix/overlays/aquamarine.nix` leaves Nixpkgs' package
unchanged. It still backports the fix to older Aquamarine, for flakes whose
Sekka follows an older Nixpkgs of their own (`inputs.sekka.inputs.nixpkgs.follows`);
that build keeps the older version string, and its distinct Nix store path
identifies it. Both Tatami and vanilla Hyprland import the shared module,
including Genkan's prebuilt installed systems.
`nix build .#checks.x86_64-linux.aquamarine` exercises the real library with null
connectors, confirms the same library with the fix reverted crashes on the same
test, and verifies Hyprland's runtime linkage. It needs no GPU or running
graphical session, and it covers only the Aquamarine Sekka's lock selects, not
the backport. `nix build .#checks.x86_64-linux.hyprland-packages` checks package
selection through the installed-system, ISO reference and standalone desktop
modules. A patch failure during an input update requires review; do not just
skip the patch.

Hyprland carries `nix/patches/hyprland-screenshare-sessions.patch`
(`nix/overlays/hyprland.nix`), which is proposed upstream as the same commit.
The overlay selects the `-0.57.patch` variants of both Hyprland fixes for
0.57 and newer, adapting them to explicit rendering contexts and workspace
capture while retaining the earlier patches for older input locks. Upstream
0.57 still needs the session cleanup and cursor fixes; version selection does
not bypass either patch or its regression checks.
The 0.57 capture variant also preserves native monitor orientation and reports
that transform to ext capture. Legacy wlr clients infer it from the output;
exporting an already upright buffer made them rotate it again and misplaced
the cursor in regional captures. Window and workspace captures stay upright.
Read the frame's zoom after the animation tick, so an immediate zoom change
also reaches a mirrored display on its first redraw.
wlr-screencopy and hyprland-toplevel-export clients, xdg-desktop-portal-hyprland
among them, ask for one frame at a time, so Hyprland keeps a "managed" session
per client and target. In 0.56.2 those sessions ended only when their monitor
disconnected or their window closed, and at any monitor scale other than 1 a
region share missed the lookup and made a new session for every frame: the
region was stored in pixels and compared with the client's logical box. Each
session is walked on every draw call, so an hour of a browser's region share
left about 144,000 sessions and Hyprland's main thread at 100% until the next
login. With the patch the requested box identifies a region session; a managed
session ends when its client disconnects, or after five seconds without a frame
request and with no frame pending; and a client holds at most 32, losing its
least recently used. `nix/overlays/default.nix` lists the shared overlays for the
flake's package set, `overlays.default` and `modules/hyprland-fixes.nix`.
`nix build .#checks.x86_64-linux.screenshare-sessions` runs the patched and
the unpatched Nixpkgs Hyprland in two disposable VMs, each with a headless
output at scale 2. It counts Hyprland's own session trace lines while a
screencopy client shares a region, the whole output and a window, holds many
regions at once, and connects repeatedly. The unpatched compositor must show
both leaks: that is the negative control. Remove the patch when a Hyprland
release includes the fix, after this check passes with the new upstream
package; review any patch failure rather than skipping it.

Hyprtoolkit 0.6.0 assumes its first advertised DMA-BUF format can be allocated
and dereferences a null buffer when it cannot. This crashes Hyprlauncher on
software graphics; 0.7.0 skips a buffer it can't allocate instead, and then
has nothing to draw into. `nix/overlays/hyprtoolkit.nix` applies `nix/patches/hyprtoolkit-buffer-allocation.patch` (and its `-0.6` copy
for a Nixpkgs still on 0.6), which preserves
successful allocations, retries with advertised ARGB8888, and can use the same
device's primary DRM node when its render node cannot allocate software GBM
buffers. The renderer keeps its original device. Failed allocation never becomes
a null-buffer dereference. The shared overlay rebuilds Hyprlauncher against it.
`nix build .#checks.x86_64-linux.hyprlauncher-software` opens the launcher with
Super+R, searches for and launches an application, then reopens, rescales and
cancels on software graphics with both supported kernel variants.
The test asserts the applied monitor scale and actual buffer sizes, reads the
visible launcher/result text within its mapped layer, and preserves full-screen
captures. Its negative control rebuilds the launcher with only this toolkit
patch removed. On 0.6 it must reproduce the original null-buffer crash; on 0.7
the allocation must fail and the launcher must keep running without ever
mapping its layer. The package
selection check covers Hyprtoolkit and Hyprlauncher in ISO references, installed
systems and standalone desktop modules. These component checks do not certify
an ISO or accelerated graphics. Remove the patch after an upstream update
passes the regression; do not skip a patch failure during an input update.

`nix/patches/hyprland-capture-cursor.patch` is a separate local fix for
software cursors appearing in screenshots and OCR even when the capture
protocol excludes them. Hyprland drew the cursor into its shared monitor
image and assumed software captures already contained it. The patch uses
the existing separate unmodified image while sharing or mirroring, omits
cursor writes from that image, and adds the pointer explicitly when a
capture requests it or a display mirrors another output. It preserves the
display's render order and uses the existing GLES 3 draw-buffer support.
Cursor overlays use the zoom transform saved with that image; capture crops
are applied afterward, without advancing the detached zoom camera. Mirrored
cursors now fade their alpha separately during source DPMS transitions;
intermediate compositing can differ, while black and awake endpoints are
preserved.
`nix build .#checks.x86_64-linux.capture-cursor-vm` runs original and patched
compositors on software-rendered virtio GPUs. Pixel comparisons cover both
ext-image-copy-capture and wlr-screencopy, cursor inclusion and exclusion,
movement, scale and rotation, blank OCR, decoded software recordings,
ordinary and detached zoom with cropped captures, and the actual mirrored
VM display including destination rotation, zoom and DPMS sleep/wake. The
original must reproduce the cursor leak. These are component checks; they do
not qualify a release image or physical graphics hardware. Remove this patch once an upstream fix passes
the same regression, and review any patch conflict during input updates.

Tatami's screenshot completion notice has a one-shot `notify-send` action
owner, which exits when the card expires or closes. Its Mako rule therefore
excludes it from history: restoring it would advertise an Edit action with
no listener. The image remains saved in the user's Pictures directory;
ordinary notification history is unchanged. The
`screenshot-notifications` flake check runs real Mako, Tatami and Satty in a
VM: fresh Edit opens the saved image, expiry leaves no dead screenshot card,
and an ordinary notice still restores. Overriding just this history setting
reproduces the old dead action as the negative control.

Tatami's Elephant (`desktop/tatami/elephant/`) carries `search.patch`, a Sekka
change that is not upstream. Stock Elephant searches applications either by
name alone (`only_search_title`, which Omarchy sets) or by fuzzy matching the
Exec line, the Comment and the keywords joined into one string. On NixOS the
Exec line is usually a store path, so "nix" and "store" listed most
applications, and a query could match across several keywords. The patch
matches the name, the generic name and each keyword on its own. It also keeps
the generic name as Elephant's subtext, leaving it empty when it repeats the
name; Walker shows it under each application's name
(`item_desktopapplications.xml`). Stock Elephant replaced it with whichever
field matched, such as the raw keyword list. Give a first-party application a
`GenericName` that says what it is and `Keywords` for what people search for,
including other systems' names for it ("task manager", "etcher"): a
multi-word query matches only a multi-word keyword or generic name.
`nix build .#checks.x86_64-linux.launcher-search` runs the patched Elephant
with Tatami's configuration over the first-party desktop entries and
stand-ins for third-party ones, without a graphical session; stock Elephant
with the same configuration is the negative control. The patch applies
without fuzz to Elephant 2.22.0 and 2.22.1. After an Elephant update, run the
check, and review any patch failure rather than skipping it.

Tatami's Sound window (`desktop/tatami/sound/`, `tatami-sound`) is a separate
GTK 4/libadwaita Cargo workspace, laid out after Aizome's Sound settings
(Settei's `panes/sound.rs`) on one page: each device list with the default
checked and its controls beneath, then applications and card profiles.
`tatami audio` (also `tatami sound`) opens it from the bar, menu or shortcut.
It uses the session's PipeWire PulseAudio interface through `pactl`, packaged
with the window. Moving an application's stream is the exception, through
`pw-metadata`, also on the window's path. pipewire-pulse's move only sets
the stream's `target.object` and `target.node` in PipeWire's default
metadata for WirePlumber to follow (-1 for the default device, so the stream
then follows the default), and PipeWire 1.6.9 acknowledges it before PipeWire
has those writes (`reply_simple_ack` in `do_move_stream`, where volume, mute
and default changes reply after a sync). `pactl` disconnects on the
acknowledgement, and the writes can go with its connection: about one run in
eight of the integration check, which makes five moves, left a stream where
it was, and two in four with PipeWire's debug logging on. `pw-metadata` sets
the same keys and syncs before it exits.
A stream with `node.dont-reconnect`, which pipewire-pulse refuses to move,
has its device menu disabled. Review this when PipeWire changes
`do_move_stream`. All reads and changes run off the GTK thread, with a
four-second deadline per command. Changes are sent one at a time in order, a
slider's values coalesced to its latest, and a reading is not shown while a
change waits. `pactl subscribe` prompts a reading after each change the
service reports, ignoring client connections (each reading makes six), and a
reading every four seconds catches anything else; the subscription restarts
every two seconds while the service is away. A section is rebuilt only when
what it lists changes; volumes, mute, balance, routing, defaults and active
profiles update in place.

A volume change keeps the balance: off center, it sets each channel as
`pa_cvolume_set_balance` would. The input level comes from the window's own
libpulse connection (`meter.rs`, after `aizome-sys`'s meter): a record stream
on the default input with `PA_STREAM_PEAK_DETECT`, 25 peaks a second, which
`pactl` cannot open. The package and the development shell link libpulse for
it. The stream is named "Peak detect"; the backend leaves level meters out of
Applications, with internal virtual-device streams, and an input counts as in
use only when an application records from it. `pactl` 17 reports card-profile
availability as a boolean and a monitor's sink as null, so monitors are
recognized by `device.class` and the parser accepts the older strings too.
Card profiles are ordered by priority, with Off last.

The window shares Tatami's GTK stylesheet through `tatami-sound/style-dark.css`,
which adds the tiles' and the level meter's Tokyo Night colors. Changing a
default does not explicitly move existing streams; routing is a separate
application control. It does not keep a second settings file: PipeWire and
WirePlumber own persistence and device policy.

```sh
nix build .#sound .#checks.x86_64-linux.sound-integration --no-update-lock-file
```

The integration check runs the packaged window under Xvfb with private
D-Bus, PipeWire and WirePlumber sessions and virtual audio devices. It checks
the device lists and defaults (the controls follow a new default), volume and
mute in both directions, balance and that a volume change keeps it, volume
above 100%, the level meter rising with sound and falling back, that the
meter is neither listed nor makes its input in use, that the window does not
read in a loop while the meter runs, playback and recording volume, mute and
routing (to the default device and to another), hotplug, service recovery, single-instance activation, and that
Escape closes the window without leaving `pactl` behind. It chooses from
popovers with the keyboard, as GTK reports a popover's items above where they
are drawn. Hardware monitors are disabled. Card/port parsing is covered by
unit fixtures shaped like `pactl` 17's output; physical ports and Bluetooth
profile changes still need hardware validation. Its captures are development
evidence using simulated devices, not screenshots of physical hardware. This
is a component check, not a Tatami session, image build, VM installation or
physical sound test.

Tatami's Displays helper sends explicit `disabled = false` and `mirror = ""`
when enabling an independent screen: Hyprland's Lua monitor API merges omitted
fields with an earlier rule of the same literal `output`, and of several rules
matching a monitor the last one added wins outright. Mirror IDs from `hyprctl`
are resolved to connector names before the settings window submits another
change. The helper checks the resulting enabled/mirror state rather than
trusting an IPC acknowledgement alone. Monitor, lid and Night Shift reads and
all changes run off the GTK thread, with concurrent changes disabled until the
result arrives and stale reads discarded.

`tatami-display-recovery.service` (`tatami displays watch`) runs with the
desktop, independently of Displays, and carries out `display_policy.rs`:

- **Closed-display mode.** With the lid closed and another physical screen
  connected, built-in panels are turned off, after another screen is confirmed
  on. Opening the lid turns back on what the lid turned off (recorded by
  connector), with its kept settings. Undocked, closing the lid blanks the
  panel with DPMS once (logind normally suspends; Keep Awake can hold that
  off), and opening it wakes the screens. A panel turned on behind a closed
  lid because nothing else is connected is blanked the same way. Tatami does
  not change logind: suspending, or not, on lid close is still
  `HandleLidSwitch*`. The default `HandleLidSwitchDocked=ignore` keeps a docked
  laptop running, unlike macOS on battery power.
- **Remembered choices.** A display turned off in Displays or with
  Super+Ctrl+Delete is recorded against the set of connected displays (their
  `desc:` selectors), and turned off again whenever that set is connected again.
  The record lives in `$XDG_RUNTIME_DIR/tatami/displays-session.json` and ends
  with the session, so a new login starts with every connected display on. A
  session from before the record is started from `monitors-off`, read before
  any change rewrites it.
- **A screen always on.** If no connected physical screen would be on, the built-in
  panel (an external one while the lid is closed, then the main display) is
  restored with its kept settings, then its preferred mode, then each connected
  screen's preferred mode. Its stale mirror is cleared in the store; its
  arranged position is kept.
- **Mirrors.** A display mirroring one that is about to go is switched to its
  own picture first, and that is confirmed before the source is turned off:
  Hyprland 0.56 ends mirrors while iterating them in `onDisconnect`.
- **XWayland's scale.** Tatami sets Hyprland's `xwayland:force_zero_scaling`,
  so X11 windows are drawn at 1×, sharp but small unless the application scales
  itself. Many read their scale from the `Xft.dpi` resource (SDL, which Steam
  uses; Chromium and Electron; Qt; GTK's text), so the watcher keeps it at 96 ×
  the main display's scale (`xwayland.rs`), rounded. The main display is
  chosen as Displays does: the kept one, else the one showing workspace 1, else
  the first one on, never a mirror. The watcher runs `xrdb -nocpp -merge`
  whenever that value changes, keeping XWayland's other resources, and retries
  every five seconds while XWayland is not up. It takes `DISPLAY` from its own
  environment, or else from the user service manager's. Applications read
  `Xft.dpi` when they start. If XWayland restarts, the value is set again only
  when the scale or the main display next changes. Hyprland's own `GDK_SCALE=2`
  (`hyprland.lua`) is unchanged.

The lid reaches the watcher as `custom>>tatami-lid-closed`/`-open` socket events
from Tatami's `switch:on/off:Lid Switch` bindings (locked, universal across
submaps, not inhibitable). It also polls logind's `LidClosed` every two seconds
for switches named otherwise, with ACPI's report as the fallback. A poll
changes the lid only when logind's answer changes, so hardware whose lid only
libinput reports keeps the bindings' state. `tatami session` applies
closed-display mode before Hyprland starts, from logind and the connected DRM
connectors, so a docked login with the lid closed never lights the panel.

Hyprland 0.56 moves floating windows by the change in monitor origin when
their workspace changes monitor, and places orphaned workspaces modulo the
new monitor's size without its position (`WorkspacePlacementController.cpp`).
Unplugging the only lit display, or replugging one whose position is still
unset, can leave windows off every screen. For three seconds after each change
in the screen layout, the watcher centers floating windows that no longer
overlap their own monitor; at other times applications may place windows
where they like. `tatami display` (also the launcher entry) brings an open Displays
window to the focused screen's workspace, centered. It replaces an instance
whose main loop does not answer D-Bus, or one without a window.

The watcher and display changes use Hyprland's command socket directly, with
a three-second deadline, rather than spawning `hyprctl`. They reconcile on
monitor and lid events and every second; normal DPMS blanking does not trigger
changes. Display changes share a bounded lock, and systemd reconnects a failed
watcher.

`nix build .#checks.x86_64-linux.display-recovery` exercises the packaged helper
in isolated namespaces against a fake Hyprland socket and a fake logind lid,
including lost events, stuck IPC, duplicate monitors, acknowledged changes
which never take effect, closed-display mode, remembered choices, mirrors,
window rescue and login preparation.
`nix build .#checks.x86_64-linux.display-recovery-vm` runs actual Hyprland in a
disposable VM and checks enabling, mirroring, extending, reloads, repeated
removal of a simulated external output, and a uinput lid switch seen by both
logind and Hyprland. That includes closed-display mode through a reload,
undocking with the lid closed, a Displays window stranded by an unplug, and
`tatami display` from another workspace. Physical docking and the lid are in
daily use on the ThinkPad X1 Carbon Gen 14; these tests guard that behaviour
between changes. Don't describe it as untested on hardware.
`nix build .#checks.x86_64-linux.displays-cursor-vm` opens the Displays window
with `tatami display`, as the bar's icon does, and checks that the cursor stays
where it was.
`nix build .#checks.x86_64-linux.tatami-aizome-displays` logs in to Aizome and
then to Tatami on a system with both, with two monitors on one virtio GPU told
apart by their EDID names. It checks that a display turned, scaled and placed
in Aizome's settings comes up the same way in Tatami, through a reload and a
change of those settings; that settings applied in Tatami then win and last
through a new login, with Aizome's unchanged; and that a display unplugged
while the display watcher is stopped loses its rule when the watcher starts.
It cannot connect a display (a virtio head comes back without its EDID), and
the recovery policy leaves `Virtual-` connectors alone, so a display connected
mid-session and recovery with Aizome's settings are not covered. This
component test does not qualify an ISO.

Displays fits its floating window inside the logical workspace, excluding the
bar's reserved space, when opened and after monitor layout or scale changes.
Scale choices wrap and sliders sit below their labels; settings remain
scrollable at the larger text scales.
`nix build .#checks.x86_64-linux.displays-fit-vm` runs the shipped Tatami session
at 1280×800, selects scale 2 through the window, checks its bounds and scrolling,
and returns to scale 1 through the visible controls. It also checks the offered
scales and reopening the window. This component test does not qualify an ISO.

Network uses the same workspace geometry. The display watcher fits it for
three seconds at startup and after a Network window opens, covering initial
size negotiation from direct desktop-entry and panel launches. Layout changes
fit both settings windows; unrelated floating windows keep their policy.
Network's pages allow horizontal scrolling on very narrow workspaces.
`nix build .#checks.x86_64-linux.network-fit-vm` covers changing scale with an
open window, reopening through the network panel, usable bounds, scrolling to
the connection's bottom controls, and the header's Back and Close buttons at
1280×800 with scales 1, 1.25, 2 and 3.2.

Pop Out (Super+O) explicitly enables floating, fits its preferred 1300×900
size to the window's own logical monitor work area, and pins it. A second
invocation unpins and returns to tiling, including for windows that were
already floating before activation. It uses the same geometry calculation
as Displays, including scale, rotation, monitor origin and reserved panels;
other floating windows keep their existing policy.
`nix build .#checks.x86_64-linux.window-pop-vm` exercises the actual shortcut
from tiled and floating terminals at scales 1 and 2, pinning across workspaces,
return to tiling, and a simulated rotated monitor at a nonzero origin.
The test also runs against the predecessor desktop module as a negative
control. It is component GUI evidence, not ISO qualification.

Tatami's software recording fallback mixes desktop and microphone audio in a
temporary PipeWire source owned by the recording helper. It resolves the actual
default endpoints, connects both before starting, and removes the temporary
graph when the recorder or helper exits. Software recording requests continuous
frames so a static screen cannot prevent stop/error cleanup from finalizing the
video; this uses more capture work than damage-only recording. `nix build
.#checks.x86_64-linux.tatami-recording` checks decoded independent tones through
real PipeWire and wf-recorder, single-source/no-audio recording, cancellation,
startup failure, interrupted processes and recovery. The component fixture
supplies the capture rectangle; it does not qualify the exact ISO's GUI journey.

`nix/installed-lock.nix` extends that external lock with Sekka itself. A clean Git build pins its commit and source hash; a dirty development build pins the exact source copied into the Nix store. The source is included on the ISO. The installed flake follows `git+https://github.com/bitemyapp/sekka?ref=nightly&shallow=1` for subsequent updates: Nix keeps that one-commit clone (`~/.cache/nix/gitv3` of each account that fetches; which do is described below), so each update downloads only the objects that changed, where a `github:` address downloaded a tarball of the whole tree every time (GitHub generated the 344 MB tarball at about 450 KB/s when measured on 2026-11-07). The content hash is the same either way, so the ISO's source still serves the first build. Nix runs Git for that fetch and passes Git's progress on to Yukimi; only installations with a developer application have Git, so the helper's PATH ends with a `gitMinimal` of its own (`YUKIMI_HELPER_PATH`, set by `apps/yukimi/nix/helper.nix`). Without Git, Nix falls back to libgit2, which reports no progress and logs `executing "git"` errors. Every other input follows Sekka's own (`inputs.nixpkgs.follows = "sekka/nixpkgs"`, and likewise `determinate`, `fh`, `applications`, `ai-apps` and `omp`). Sekka's `superluminal`, `tracy` and `uta` inputs are the exception: only Sekka's own outputs use them, as catalog packages (`nix/components.nix`), so the installed flake doesn't name them and they stay locked beneath Sekka, where updating it moves them just the same. Updating Sekka therefore moves them together, and only to revisions the nightly workflow has checked and confirmed a fresh system downloads entirely: it moves `nightly` only then, so nothing upstream publishes reaches an installed system untested, and no update compiles. The exception is an unfree application whose licence forbids redistributing it, such as Superluminal: Sekka's binary cache carries only applications anyone may redistribute, so updates download it from its maker and build its small wrapper on the machine. The `tracy` input is bitemyapp's fork of Quince-Pie's flake, which nothing updates on its own: the nightly signs and publishes Tracy's build, so only upstream changes reviewed and pushed to the fork reach it. The `uta` input names its revision, so the nightly's input update never moves it: Sekka builds Uta against its own Aizome (`nix/uta.nix`), so a new Uta is a change to `flake.nix`, built with the Aizome it will run with.

Update the distro through **Yukimi → Updates → Update** or `sekka-update`.
The GUI checks flake updates before requesting administrator access. It copies
the source Nix actually sees to a private temporary directory, preserving Git
revision metadata, tracked-file selection and the repository layout around
subdirectory flakes. It borrows Git objects read-only with an independent
index and no checkout or hooks. It applies the requested migration/branch
and input changes there, and evaluates a Nix dry
run with import-from-derivation disabled. Evaluation failures stop the update
and display Nix's diagnostic without writing the installed configuration.
Snapshot, migration and update fetches stream Nix's structured activities and
Git's carriage-return progress to the GUI while the commands run. The helper
also retains stderr for diagnostics; only the dry-run command uses plain logs,
whose build-plan headings the check reads before classifying derivations.
Uncached package builds that compile are named in a separate confirmation:
they are unverified, not necessarily incompatible. This would flag an uncached
cargo-geiger before attempting its build, but cannot predict its compiler or
native-library errors. The check sorts the planned builds as the nightly's
coverage gate does (`kind` in `preflight.rs` and in
`scripts/check_cache_coverage.py`; the cases in
`apps/yukimi/crates/yukimi-system/data/build-kinds.json` run in both tests, so
the two rules change together), and three kinds do not trigger that warning:
generated configuration (`preferLocalBuild`, or `allowSubstitutes` off),
fixed-output downloads, and what is put together without a C compiler
(`stdenvNoCC`) or any other compiler or build tool among its inputs. Every
system has builds of that last kind that no cache can hold, such as its own
initrd, its SSH server's checked configuration, and Determinate Nixd assembled
from its download. A compiler's runtime libraries alone are not a compiler:
an input wanted only for its `lib` or `libgcc` output does not count. Chrome,
Superluminal and the runtime roots Steam and Discord run in are put together
beside GCC's (libstdc++, in the `lib` output of `gcc`), so they are of that
last kind too. One kind of build that compiles nothing is still named: an
unfree application Sekka's cache may not carry, when its package unpacks its
maker's download with Nixpkgs' full `stdenv` (VS Code, Discord, ChatGPT). Its
derivation does not say that nothing is compiled.
The check uses the user's configured caches; a cache introduced by the update
may therefore cause a conservative warning until the root build reads it.

Proceeding uses the exact checked lock stored in Nix, with root independently
validating the permitted input changes and rejecting a configuration changed
since the check, including a new Git revision with identical files. It does
not refresh the inputs again after confirmation.
Cancellation, evaluation errors and unreadable results never start the root
update. Source downloads and Nix store writes are possible during the check;
package builds, profile changes and activation are not. This GUI preflight
covers Sekka updates, other flake inputs, Early updates and branch changes.
Channel-based systems and direct `sekka-update` retain their existing flow.
For a read-only command-line check use `yukimi-helper preflight --sekka`
(or `--update input`), without sudo. A successful check is not a guarantee
that later compilation, downloading or activation will succeed.
`nix build .#checks.x86_64-linux.yukimi-preflight` runs real Nix and the
packaged helper in disposable namespaces with private stores and sentinel
builders; it checks warnings, evaluation errors, Git revisions and worktrees,
sibling imports, stale sources and lock validation. These are component
tests, not ISO installation qualification.

The GUI and CLI use the privileged helper transaction: recognize/migrate the flake,
back up the configuration, update the selected inputs, and build the host once.
A flake at the installer's original `github:` address for Sekka's `main`
(or its default branch) is moved to
`nightly`, and each of the other inputs still at the address Sekka's
installations have used is made to follow Sekka's (`yukimi_config::sekka`).
Early updates are the exception: `git+https://github.com/bitemyapp/sekka?ref=main&shallow=1`, written
only when chosen (Early updates in Aizome's Yukimi, `sekka-update --early`,
or the helper's `--follow sekka=main`), stays, so the system gets every change
as soon as it's merged, before the nightly checks; whatever the binary cache
doesn't have yet builds on the machine. `--nightly` (`--follow sekka=nightly`)
goes back. Git addresses following `main` are recognized as early updates
with or without `shallow=1` and regardless of query parameter order.
The known default, nightly and early-update `github:` addresses move to Git
(`sekka::fetched_with_git`). Custom refs, pins and addresses with additional
settings stay unchanged: a GitHub ref can be a tag or pull-request ref,
where an unqualified Git ref would instead name a branch. Existing Git
addresses also stay unchanged, and update checks retain their own targets.
The check runs as the person at the desktop, and root repeats it before
accepting the lock it proposed, each with a Git cache of its own. When the
request changes an input's address (Sekka's move to Git, early updates on or
off, another branch for any input), the old lock entry no longer answers it,
and Nix fetches the input to lock the new address. The check needs that
answer. Root doesn't use it: `lock::check_update` asks only that an updated
input comes from the address root's own lock gives it. Root's copy therefore
starts from the checked lock's entries for the updated inputs
(`lock::with_checked_sources`, through `Candidate::prepare_to_judge`). Nix
keeps an entry that is for the address root's own flake names, and fetches
nothing. It replaces an entry for any other address by locking the input
itself, and `check_update` then refuses the checked lock as before. Only an
entry's `original` and `locked` are taken, and only for inputs being updated.
A legacy flake that gains its `sekka` input in the same update has no entry
to start from, so root still fetches there.
Root's build needs the source of each commit the check found, and Nix doesn't
always leave a fetched source in the store. With `lazy-trees = true`, which
Determinate Nix sets on Sekka's installations (both machines checked have
it), and in nixpkgs' Nix (2.35.6 when measured), it stays in the fetching
account's Git or tarball cache, and root fetched the checked commit itself
when it built, on every update through Yukimi. The check therefore ends by
putting each updated input's source in the store (`preflight::keep_sources`):
Nix names the locked address (`builtins.flakeRefToString`), and
`nix flake prefetch` copies it from that account's cache with nothing more to
download. Root's Nix then uses the copy. For Sekka this is one more copy of
its tree in the store with each update: 299 MB in 0.6 s on wx-workstation.
Only inputs with a lock entry of their own are kept. The inputs that follow
Sekka's (`nixpkgs` and the rest) move with it and aren't, so root fetches
what it needs of them as before. An input that can't be kept is left for
root to fetch. `YUKIMI_TEST_NIX_CONF='lazy-trees = true'` runs
`tests/test_yukimi_preflight.py` as an installation's Determinate Nix
behaves; the flake's check runs nixpkgs' Nix.
The migration reads Nix attribute paths and literal strings through `rnix`,
then parses flake URLs with `fluent-uri` (RFC 3986) and Nix's ref/revision
rules. It reconstructs changed URLs with the URI builder and writes only the
affected Nix syntax nodes. Branch switching and update-target selection use
the same parser; percent encoding, literal `+`, duplicate query keys and
commit pins have the same meaning across these operations. The offline
`reconstruction_agrees_with_nix` test compares reconstructed URLs with
`builtins.parseFlakeRef`; run it explicitly with
`cargo test --locked --manifest-path apps/yukimi/Cargo.toml -p yukimi-config reconstruction_agrees_with_nix -- --ignored`.
Lock-file descriptions, GitHub links/API requests and FlakeHub release URLs
use the same URI component encoders. Branch controls read the lock's `ref`
directly; update-cache identities serialize source metadata rather than
reusing visible labels, so a changed pin invalidates the previous answer.
When GitHub can't be asked about a Git source (its hourly limit, say), the
check keeps GitHub's answer instead of locking it anew with Nix, which would
clone the repository into the user's own cache.
One given an address of one's own keeps it, and Sekka follows it; that
system may then build Sekka's packages itself. The build passes the binary
caches the new configuration names (as root, so the daemon accepts them), so
a cache an update adds already serves that update. While it builds or
downloads, the helper stops it if less than 4 GB stays free where Nix keeps
the store or builds (`/nix`, `/tmp`), and it doesn't start below 10 GB; the
configuration is put back either way. Installed systems also have Nix
collect garbage below 5 GB free (`installer/genkan/rust/system/store-space.nix`).
The ordinary GUI action updates Sekka, and with it everything that follows
it, along with any other source with a newer revision; the CLI updates only
Sekka. Sources that don't follow Sekka keep their own rows.
The default `auto` mode compares boot artifacts, kernel parameters, startup
compatibility, the declared display/graphics/sleep-manager identity, effective
session-critical systemd units (including aliases and drop-ins), and NixOS
switch inhibitors before choosing `switch` or `boot`. Tatami's login entry
starts `uwsm` and `tatami` from `/run/current-system/sw/bin`, as NixOS's own
uwsm sessions start their compositors, so a Tatami build leaves the display
manager's session list (`XDG_DATA_DIRS` in its unit) unchanged and can switch
live; the next login starts the new Tatami.
`nix build .#checks.x86_64-linux.tatami-session-entry` keeps store paths out
of the entry. After a live switch
(an update or a rollback) that adds, removes or changes a `.desktop` entry,
for everyone or in a user's own profile, the helper restarts
`tatami-elephant.service` in each signed-in user's session
(`systemctl --user --machine=<user>@.host try-restart`). Elephant watches the
application folders it found at sign-in through `/run/current-system` and
`/etc/profiles/per-user`, so it would otherwise miss the change until the next
sign-in; Walker reconnects to it by itself. Sessions without Tatami have no
such unit, and the restart never fails the update. Configuration changes,
branch changes, and rollbacks use the same planner. A missing compatibility
manifest stages the transition for boot. D-Bus catalog trigger changes remain
live when both unit definitions specify reload-on-change and every other unit
setting matches; changes to its executable or reload policy still stage for boot.
A display manager unit that says `X-RestartIfChanged=false` before and after,
and differs only in `XDG_DATA_DIRS` directories holding nothing but
`wayland-sessions` and `xsessions`, also stays live when every session entry it
may have read (the booted system's, or the active one's if it has restarted)
is unchanged in the target: sessions were only added or removed. NixOS leaves
it running, and it lists the new sessions from its next start; the completion
message says so. GDM, LightDM and Plasma Login Manager find sessions that way;
greetd's greeter finds them through its configuration file, whose changes still
stage. A changed entry still stages, and the reason names its desktop: most
entries start their desktop by store path (`startplasma-wayland`, Hyprland, an
X session script), so until a restart the running login screen would start the
previous version.
The system's own choices travel with an update or go alone: the Nix module
declares which settings of the main configuration file Yukimi may write, and
to which values (`programs.yukimi.choices`, listed in `/etc/yukimi/system.json`;
Sekka declares `calamares.desktops`, `calamares.defaultDesktop`,
`calamares.loginScreen` and `calamares.autoLogin` in
`installer/genkan/rust/system/desktops.nix`, and `calamares.bootSplash.enable`
in `installer/genkan/rust/system/boot-splash/`).
`yukimi-helper change --choose SETTING=VALUE[,VALUE]` (and `sekka-update
--choose`) refuses any other setting or value, writes a string, a list of
strings or a boolean as declared (a `boolean` choice's options are `true` and
`false`, given as strings so older readers of `system.json` still parse it).
A `people` choice (`calamares.autoLogin`, who logs in by themselves) takes no
value for no one, written as `""`, or a name the helper checks against
`/etc/passwd` as it writes it: an account from uid 1000 to 59999 with a login
shell, so people added in Settei after installing count. It also reads
`/etc/shadow` and refuses an account that can't open a session with nobody
asked anything, by pam_unix's account rules (`check_shadow_expiry`): an
expired account, or a password that has to be set at the next login (a
person added without one) or changed (`chage -d 0`, or one as old as the
account's maximum, from that day on; one with no last change doesn't age).
It refuses a locked password too (`!` before a hash: `passwd -l`, and
AccountsService's `SetLocked`), though PAM's account check passes it and an
automatic login would open that session: an account locked after it was
chosen still logs in by itself. A bare `!`, as NixOS writes an account
declared without a password, is taken. The helper builds
once with the rest of the change, so choosing
Aizome's login screen is a click and a password, with the same switch-or-boot
planning and Restart button as an update. A changed login screen always stages
for the next start.
`calamares.autoLogin` defaults to `null`, preserving an existing
`services.displayManager.autoLogin` configuration. Its choice reports the
effective display-manager setting. Selecting a person or no one explicitly
overrides ordinary definitions of that setting (priority 90), including
disabling an existing automatic login; `mkForce` policy still wins.
Settei offers only the accounts the helper takes (local, uid 1000 to 59999,
a `useradd`-style name, a login shell; an empty shell field is `/bin/sh`;
with no password still to set, naming whoever that leaves out;
AccountsService's `Locked` is also true of an account declared without a
password, so a locked or expired one is left to the helper to refuse), and
re-reads `system.json` every two seconds while a proposal waits in Yukimi.
It doesn't remove the person the choice names: the remove sheet offers to
turn automatic login off in Yukimi first, and removes them once the next
start's choice no longer names them. It reads the choice again when Remove
is pressed, so one applied in Yukimi while the pane stayed open counts.
On Aizome's login screen the choice is greetd's initial session
(`desktop/aizome/nix/greeter.nix`). greetd exits with status 1 when that
session can't start, before it notes its first run. So whenever greetd has
an initial session (from this choice, from
`services.displayManager.autoLogin`, or set as greetd's own
`settings.initial_session`), the unit marks greetd's run file whenever
greetd stops and restarts it after that exit (and after a clean one, as
NixOS does without an initial session): the login screen comes up instead,
and no restart logs anyone in again. Those units also stop after five starts
in three minutes (the greeter waits up to 20 s for its compositor before it
gives up), so a greeter that can't start leaves the unit failed and a text
console usable, where restarting without end would take the console back
each time. The live image's greetd unit is one of them: it logs in by
itself. A unit without an initial session is as NixOS makes it.
`checks.x86_64-linux.aizome-automatic-login` boots the fallback: an account
that is gone, one that has to set a password, then one that can log in.
The other two login screens show themselves for some of these and not for
others. GDM does only for an account that is gone: for one that has expired
or has a password to set or change, its automatic login fails and no login
screen follows. Plasma Login does for one that is gone or has expired, and
for a password to set where there is none; where a password exists and has
to be changed, its automatic login waits for the old one, which nobody is
asked for, and no login screen follows either. So each of their units'
`preStart` (`installer/genkan/rust/system/desktops.nix`, `canLogInByItself`)
reads `/etc/shadow` by the helper's account rules and, for such an account,
turns automatic login off for that start: in GDM's runtime configuration
(`gdm-runtime-config`, `/run/gdm/custom.conf`), and for Plasma Login, which
reads no settings from `/run`, through the last of its drop-ins
(`/etc/plasmalogin.conf.d/zz-this-start.conf`, a link to
`/run/plasmalogin-this-start.conf`). Keep that script and
`yukimi_system::people::blocked` alike. No check boots GDM or Plasma Login
this way; they were run in disposable VMs. On standalone
Aizome, Settei queries the active greetd service through systemd and reads
the configuration named by its `ExecStart` arguments, including NixOS's
store path. Under greetd, and on NixOS under any login screen (NixOS writes
GDM's `custom.conf` read-only, and SDDM and Plasma Login never read
AccountsService), it shows the setting as controlled by the configuration;
only other systems use AccountsService's flag.
`sekka-update --boot` explicitly
stages the update; `--switch` requests live activation but refuses an unsafe
transition before committing configuration edits. A target-side NixOS
pre-switch check also rejects unsafe activation from older updaters and other
rebuild frontends, before they can stop the desktop. Do not copy the root lock verbatim
into an installed machine: it lacks the Sekka input until the installed lock
is generated.

For installations without the new updater, `nix run github:bitemyapp/sekka/nightly#update`
bootstraps it without installing a user profile package. The CLI uses the
helper beside its own executable, including when run from the Nix store;
polkit asks for administrator authentication. `--print-flake` prints the
proposed configuration without mutation or authentication.

Migration recognizes the predecessor installer's explicit input declarations
and replaces only the three first-party inputs and the module reference.
It preserves external URLs and locks, configuration modules, user choices,
hardware settings, and `system.stateVersion`. Unrecognized customizations
require manual migration. Failed builds and cancellation before activation
restore the touched files. A helper process lock serializes Yukimi changes;
configuration snapshots under `/var/lib/yukimi/configurations` accompany
generations, including `flake.nix` for rollback across migration. Activation
is allowed to finish once started; it never initiates a reboot.

The authenticated helper launches the entire operation in an independent systemd
service. The client follows progress from regular files, rather than connecting
activation's output to a GUI-owned pipe. Closing Yukimi requests cancellation
before commit; after commit the worker finishes even if the client is killed.
Root-only logs and atomic results live under `/var/lib/yukimi/operations`, with
30-day tmpfiles retention. The worker holds the transaction lock until it has
finished; losing its client does not release the lock.

`/var/lib/yukimi/update.json` records the built target and activation outcome,
written atomically before and after activation. A failure cannot be mistaken
for a ready boot just because the system profile moved. Completion is recomputed
from selected, active and booted systems, rather than a sticky reboot flag.
Booting the prepared generation clears its request. `sekka-update --status --json`
exposes the same assessment used by the GUI. The GUI has one persistent completion
row, with reboot taking precedence over sign-out; it does not repeatedly pop up
dialogs or require Yukimi to autostart.

Tatami records its loaded component identities at session launch in
`$XDG_RUNTIME_DIR/tatami/update-session.json`. An unprivileged frontend invokes
`tatami update-session` after a verified live switch. Safe configuration reloads
advance only the fingerprints actually applied. Compositor/session environment
changes wait for login, and failed reloads remain explicitly unverified.
Unchanged pinned Hyprland configuration does not request sign-out. Active Keep
Awake holders survive both NixOS live activation and appearance reloads; their
implementation advances at a fresh session without dropping protection mid-update.
Session verification checks the boot, the active UWSM compositor service and its
session environment file, and (for new receipts) the service invocation ID.
UWSM deliberately omits `XDG_SESSION_ID` from the shared application environment;
its absence in Yukimi is not evidence of a different login session.

```sh
nix build .#checks.x86_64-linux.update-completion
python3 tests/test_tatami_update.py /nix/store/…-tatami/bin/tatami -v
```

The completion VM exercises the helper under real systemd, kills its client during
live activation, verifies persistent results and a surviving graphical session,
rejects a display-manager transition before service shutdown, switches live when
a session is only added to the login screen's list, stages one that changes an
entry the login screen started with, and stages a rollback with changed boot
parameters. It boots that prepared generation through UEFI,
verifies that the restart request disappears, and captures the GUI. Its desktop
is IceWM; it does not reproduce physical GPU teardown or claim Hyprland hardware coverage.
Namespace fixtures test helper transactions and Tatami reload failures without
changing the host desktop.

`python3 tests/test_sekka_update.py result/bin -v` tests the packaged CLI and
helper in a rootless bubblewrap namespace. It covers migration, repeat updates,
following Sekka and the new system's caches, a Nixpkgs of the system's own,
early updates and the system's declared choices (and refusing undeclared
ones), who logs in automatically (and refusing someone whose account can't), refusing to start without room, failed builds, cancellation, concurrent operations, closed progress pipes, unsafe
explicit switches and rollbacks, and UWSM session identity. Nix and
systemd actions are stubbed; also evaluate/build a copy of the installed host
flake to check actual module and dependency compatibility before deployment.

Standalone users can import `sekka.nixosModules.tatami` with `programs.tatami.enable = true`, or `sekka.nixosModules.yukimi` with `programs.yukimi.enable = true`, without enabling the whole distro. Set `inputs.sekka.inputs.nixpkgs.follows = "nixpkgs"` in the consuming flake.

## Binary cache

Sekka overrides `cargo-geiger` 0.13 (`nix/overlays/cargo-geiger.nix`, wired by `modules/cargo-geiger-fix.nix`) because its locked `libgit2-sys` needs
libgit2 1.8, while Nixpkgs supplies 1.9 and its Cargo setup hook disables
vendoring. The override permits the bundled libgit2 after that hook and
supplies system zlib, libssh2 and SQLite alongside OpenSSL. It applies to
installed systems and live media, including packages added through Yukimi. The
`cargo-geiger` package/check builds it with its upstream tests, and the cache
publisher includes it so an installed copy cannot force users to compile it
during an update. Both cache workflows explicitly verify its downloadable
closure too; it is outside the installer catalog covered by `installed-systems`.
Remove the override when the pinned upstream package builds without it.

Sekka also carries a self-retiring backport of `NixOS/nixpkgs#596428` for
Discord 1.0.171+ (and PTB/Canary/Development) in `nix/discord-fix.nix`, applied
to the installer/Yukimi application catalog (`installer/genkan/rust/src/catalog-package.nix`)
and to system `pkgs` (`nix/overlays/discord.nix`, wired by `modules/discord-fix.nix`
and `overlays.default`). Discord 1.0.171 removed its legacy module updater, so
Nixpkgs' staged `~/.config/discord/<version>/modules` link is ignored unless
`resources/build_info.json` sets `disableUpdater` and `localModulesRoot`. The
fix wraps `callPackage` inside `.override` so sibling channels and downstream
`.override` flags (`withVencord`, `useFHSEnv = false`, `disableUpdates = false`,
etc.) remain intact, and steps aside once Nixpkgs supplies `localModulesRoot`
or adds `jq` to `unwrappedDiscord.nativeBuildInputs`. Discord is unfree and not
published to `cache.sekka.computer`. `checks.x86_64-linux.discord-startup`
launches both catalog and standalone Discord in a VM with Sekka's patched GNOME
Keyring (`nix/vm-keyring.nix`, `tests/vm_helpers.py`), while
`checks.x86_64-linux.overlay-contracts` and `checks.x86_64-linux.repo-guards`
guard carried overlays and VM checks structurally. Remove `nix/discord-fix.nix`,
`nix/overlays/discord.nix`, `modules/discord-fix.nix` and their imports once
both pinned Nixpkgs inputs carry `NixOS/nixpkgs#596428`, while keeping
`checks.x86_64-linux.discord-startup` so a future Discord or Nixpkgs update
cannot break startup again.

`https://cache.sekka.computer` serves Sekka's own packages and its patched
Hyprland stack, so installations and updates download them instead of
compiling them. It is the Cloudflare R2 bucket `sekka-cache` behind a custom
domain in the maintainer's Cloudflare account; `sekka.computer` is registered
at Porkbun with Cloudflare DNS. Paths are signed with `cache.sekka.computer-1`.

Installed systems and the live media use it through
`installer/genkan/rust/system/binary-cache.nix`
(`calamares.binaryCache.enable`, default on). The flake's `nixConfig`
advertises the same cache to people building this flake elsewhere: Nix asks
before accepting it (and ignores it non-interactively) unless
`accept-flake-config` is set, and only trusted users can add a substituter
that `trusted-substituters` does not already list.
`nix build .#checks.x86_64-linux.binary-cache` checks that the flake, the live
media and an installed system name the same caches and keys, and that only an
installed system with NVIDIA's driver adds the CUDA cache below.

The same module adds numtide's `https://cache.numtide.com`
(`calamares.binaryCache.numtide.enable`, default on), signed with
`niks3.numtide.com-1`, as `numtide/llm-agents.nix` documents. It serves the
catalog's AI applications as built from that flake's own lock, which installed
systems keep, so an update that moves `ai-apps` downloads them instead of
compiling them. Its `nix-cache-info` asks for priority 30; the URL's `?priority=55` makes Nix ask
it last, only for paths neither cache.nixos.org nor Sekka's cache has. A
system's daemon takes a new substituter only once activated, so Yukimi's
helper passes the new system's caches to the build that adds them (`caches` in
`apps/yukimi/yukimi-helper/src/main.rs`). A build started another way, such
as `nixos-rebuild`, still builds anything new itself the first time.

On a system with NVIDIA's driver the module also adds the NixOS CUDA team's
`https://cache.nixos-cuda.org` (`calamares.binaryCache.cuda.enable`, which
follows `calamares.nvidia.enable`), signed with `cache.nixos-cuda.org`, as the
NixOS wiki's CUDA page documents. CUDA is unfree, so cache.nixos.org has no
CUDA build of anything and Sekka's cache can't publish one. That team's Hydra
builds Nixpkgs with CUDA on, the unstable channel Sekka follows included.
Without the cache, a CUDA llama.cpp compiles again whenever Nixpkgs changes
it, twice in the week before the cache was added. Three limits:

- Only Nixpkgs' own builds are there. `llama-cpp.override { cudaSupport =
  true; }`, `pkgsCuda.llama-cpp` and `nixpkgs.config.cudaSupport = true` all
  give the store path the cache has; other `cudaCapabilities`, or an overlay
  under the package, give one it doesn't.
- Nothing promises a build is there by the time a nightly locks its Nixpkgs.
  The reference systems have no CUDA build, so
  `scripts/check_cache_coverage.py` neither lists this cache nor covers what
  it serves; a build it lacks compiles as before. (NVIDIA's driver itself
  isn't a CUDA build: Sekka's cache publishes it.)
- Its key is trusted for any path the earlier caches lack, as numtide's is.
  `?priority=60` makes Nix ask it last (its `nix-cache-info` says 50, as
  Sekka's does).

The flake's `nixConfig` leaves it out, since nothing built from this flake is
a CUDA build. So do the live media, which carry NVIDIA's driver for any
machine but don't import `nvidia.nix`.

The cache workflow publishes every commit that reaches `main` (see Caching
main), and the nightly workflow every revision it moves `nightly` to (see
Nightly builds); the release workflow does not touch the cache. To publish by
hand, from a clean checkout of reviewed `main`:

```sh
nix run .#push-cache
```

It builds `genkan`, `tatami`, `displays`, `wallpapers`, `yukimi`, `kakehashi`, `uta`,
`uta.source` (Uta's GPL-3.0-only build's sources, published beside it),
`aquamarine`, `hyprland`, `cargo-geiger`, `tools` and `installed-systems`, then
checks their runtime closures against the upstream caches and Sekka's cache
before creating any archives. `installed-systems` is an
installed system for each desktop the media offers (`respin.referenceDesktops`),
one with all of those desktops together, one with every catalog
application anyone may redistribute, and one with NVIDIA's driver for each
kernel Genkan offers (latest and LTS). Each has what
`templates/flake.nix.in` adds to every installed system beside Sekka's
modules (FlakeHub's `fh`). So everything Sekka's modules
change and every application one can choose is covered without a list to
keep up:
Hyprland and what uses its patched Hyprtoolkit (hyprlauncher among them),
Elephant, the wallpapers, `fh`. Only paths absent from cache.nixos.org, Determinate's
cache, numtide's cache and Sekka's cache are exported and compressed. Existing
Sekka archives are checked for availability and advertised size; missing or
truncated archives are staged again. A published path that differs from the
local build (one that is not reproducible) stays as published, with a note.
Cache-query failures stop preparation.
`scripts/prepare_cache.py` streams each missing path's canonical NAR through
zstd, checks its hash and size against the local store, and uses Nix to sign
the resulting narinfo. It stages no archives for a fully cached closure.
All staged archives are uploaded before any of their narinfos, without listing
the whole bucket. Determinate Nixd remains excluded: its exact derivation can
assemble it from Determinate's download, and the separate coverage gate checks
that fallback and affected cached ancestors need no compiler. Clients substitute each
reference separately, so the shared libraries come from cache.nixos.org; the
Sekka cache is incomplete on its own, and `nix copy --from` it alone fails.
The packages are evaluated refusing unfree packages. `installed-systems`
allows only those anyone may redistribute (`nix/redistributable.nix`: every
licence a package names has Nixpkgs' `redistributable`), in the systems'
own Nixpkgs and in the applications' (`redistributable` in
`nix/reference-systems.nix`, which `checks.aizome-chanoma-defaults` holds it
to). So the cache backfills what cache.nixos.org, which builds nothing
unfree, leaves out: NVIDIA's driver for each kernel, Steam, and Chanoma's
snes9x and Genesis Plus GX cores. Google Chrome, VS Code, Discord, Slack,
Spotify, Obsidian, the AI desktop apps and Superluminal (whose package
names no licence, so the catalog's `unfree` flag decides) forbid it, and
are never published: one of those added to a desktop, or pulled in by an
application, makes the push fail rather than publish it.
Installed systems at the same lock use the identical store paths.
The command also writes `nix-cache-info` with priority 50, so Nix asks
cache.nixos.org (40) first.

The main/nightly update-download gate still verifies complete runtime coverage
after publication. `nix build .#checks.x86_64-linux.cache-publication` tests
selective exports, warm and one-output-changed publication, archive repair,
a published path built differently, content-addressed metadata, an HTTP
destination, failure propagation, Nix signatures and fresh substitution across
multiple disposable caches. `SEKKA_CACHE_URL` and `SEKKA_CACHE_BUCKET` point a test
publication at an alternate cache and the bucket behind it (with
`SEKKA_CACHE_ENDPOINT` and `SEKKA_CACHE_PROFILE` for the account); they must
name the same cache, or paths the bucket lacks look published.

The push needs two credentials, neither of which belongs in the repository:

- The signing key, `~/.config/sekka-cache/cache.sekka.computer-1.sec`
  (`SEKKA_CACHE_CONFIG` overrides the directory). Keep a backup: replacing it
  means a new key name in `binary-cache.nix` and `nixConfig`, with the old
  public key kept until installed systems have updated.
- An R2 API token with Object Read & Write on `sekka-cache` only, stored as the
  AWS profile `sekka-cache` (region `auto`):

  ```sh
  nix run nixpkgs#awscli2 -- configure --profile sekka-cache
  ```

  `AWS_ACCESS_KEY_ID` and `AWS_SECRET_ACCESS_KEY` in the environment take its
  place, as in the nightly workflow.

Nothing removes old paths from the bucket. Do not use R2 lifecycle rules for
that: unchanged paths keep their first upload date while still in use. R2
bills storage beyond its free 10 GB a month; downloads are free.

## Genkan

Genkan is two Cargo workspaces in `installer/genkan`:

- `rust/` (`calamares-nixos`): the backend (discovery, validation, the plan,
  the Wi-Fi snapshot, the helper's session protocol) and the privileged
  helper, `calamares-nixos-helper`. It has no interface dependencies; the
  helper, the VM fixture and the storage tests build from it alone.
- `ui/` (`genkan`, executable `calamares-nixos`): the window, an Aizome app
  on `aizome-kit`. It depends on the backend and on
  `desktop/aizome/crates/aizome-kit` by path, and Cargo reads Aizome's
  workspace manifest for the versions the kit inherits. It isn't a member of
  Aizome's workspace, so Aizome's package doesn't carry the installer and
  neither rebuilds the other except through the kit's crates and Sukumo.
  Its lock was seeded from Aizome's, giving the kit and Sukumo the
  versions Aizome builds them with; when Aizome's lock moves their
  dependencies, move Genkan's to match.

`installer/genkan/nix/package.nix` builds the helper from `rust/`'s lock and
the window from `ui/`'s with the kit and Sukumo, then installs the
helper beside the window: the window starts it through pkexec from its own
directory, and the Polkit policy names that path. The package keeps the GTK
interface's executable, desktop entry, application id and policy names.

The window is a kit program (`ui/src/app.rs`): Genkan's state and the
messages that change it. Disk discovery, memory, time zone detection and
GitHub run on the kit's workers; page cache warming, review (validation, the
Wi-Fi snapshot, starting the helper) and the helper's events come from
threads of their own as messages. Answers to a superseded request are
dropped, and a superseded helper session with them, which cancels it. The
views are in `ui/src/view/`; the world map and the partition bar are
canvases. On the live media the window opens with the Aizome session, and
says so when copy-to-RAM fell back to the media.

```sh
nix build .#genkan
nix develop
cargo test --locked --manifest-path installer/genkan/ui/Cargo.toml
```

The tests in `ui/tests/pages.rs` drive the program headlessly with the kit's
harness, on sample data: every page draws and says what it should, and the
checks between steps, the review's confirmation and the rule against closing
while installing hold. Set `AIZOME_FONT_DIR` (`nix build .#aizome-fonts`) for
Aizome's type and `TZDIR` for the map; the package's check phase sets both.
`GENKAN_PICTURES=dir` also writes each page in Night and Day.

In debug builds, `CALAMARES_UI_PREVIEW=welcome|disk|account|github|desktop|applications|location|keyboard|review|ready|prepfail|install|done|failed`
opens the window on that page with sample data, touching no disks, network or
helper, and `CALAMARES_UI_SIZE=800x600` sizes it. Release builds read
neither. Outside the live media only previews are useful: reviewing reads the
media's root-owned settings and starts the helper through Polkit.

Genkan's window has the app ID of the GTK interface it replaced,
`org.calamares.NixOSRust`, so Aizome's compositor names it alongside its own
`org.aizome.…` apps in `aizome-comp-logic/src/cmdkey.rs`: kit apps take ❖ as
is. Without that, the compositor turned ❖A into Ctrl+A for Genkan, and the
kit's text fields, which select all with ❖A, selected nothing.

### The keyboard step

The Keyboard step asks for the key just left of the space bar as it opens:
the compositor catches the next key for Genkan with its keyboard
(`catch-key`, as Settei's keyboard setup asks; `aizome_ipc::setup` has the
shared catching and the wording), so no app hears it and a modifier key alone
counts. Esc, Stop, or leaving the step gives the wait up, since every app
loses its keys meanwhile; previews never wait unasked. Its one choice is
the common case: Alt there (most PC keyboards), and it recommends swapping
left Alt and Super (`altwin:swap_lalt_lwin`), which the person can decline.
Right Alt (AltGr) stays available for accents and symbols. ❖ there needs nothing. Any
other key stays as it is, and the step says Genkan swaps only left Alt and Super;
Settei has the other arrangements. Outside Aizome the step says it can't
hear the key and offers the swap alone.

The request carries the answer as a closed choice (`SuperKey`, `super_key`),
and the configuration gets `services.xserver.xkb.options` only for a swap.
That one setting reaches every keyboard: the console, the login screen,
Tatami's Hyprland, X11 sessions, and Aizome's session, which starts from the
system's keyboard (`XKB_DEFAULT_*`, see [Aizome and IBus](#aizome-and-ibus))
until Settings changes it. Keyboards plugged in later inherit those settings;
Settei can optionally give them keys of their own. The compositor gives
libxkbcommon every keymap's options, empty ones included: given none, it reads
`XKB_DEFAULT_OPTIONS`, and the system's swap came back for settings that
cleared it and for a Mac keyboard set up to keep its ⌘.

```sh
nix build .#checks.x86_64-linux.genkan-keyboard -L
```

The check boots an Aizome VM with the modules installed systems import and
the left-only swap Genkan writes. It presses QEMU's keys: Alt and A select all in
Genkan's text fields, as ❖ does once the person's settings undo the swap (as
in the live session); the keyboard step refuses the space bar, suggests the
swap for Alt, takes it being declined, stops at Esc, and leaves Control as
it is, saying so. Hotaru and foot run fish, which no application brought.
Hotaru also respects an explicit Bash override and follows changes to the
system shell default in new tabs while Fish remains installed. The core
keymap test checks that the recommended swap preserves German AltGr+Q (`@`).
The fixture installs with the swap (`CALAMARES_TEST_SUPER_KEY=as-is` opts
out) and checks it in the installed configuration and Aizome's session
environment.

## Aizome

Aizome's source is in `desktop/aizome`, a Cargo workspace of its own with its
NixOS module, VM checks and documentation (`desktop/aizome/docs/`). It moved
here from [bitemyapp/aizome](https://github.com/bitemyapp/aizome), which keeps
its history ([migration record](docs/migration.md#aizome)). Changes to Aizome
are Sekka pull requests now, and reach the nightly with the rest of Sekka.

`desktop/aizome/nix/default.nix` gives what Aizome's flake gave: its packages,
module, checks and development shell, built with Sekka's Nixpkgs.
`nix/components.nix` hands them to the rest of Sekka as `inputs.aizome`, as it
does Tatami's and Yukimi's.

```sh
nix build .#aizome .#aizome-fonts
nix develop .#aizome
nix build .#aizome-checks.session -L
```

Kit applications announce their native command-key handling to the compositor
before opening windows. The `native-command-keys` IPC request belongs to its
connection and uses the socket's process credentials, so third-party app IDs
work without an allowlist. Closing the last announcing connection restores
ordinary command-key translation for that process. An app waits up to a
second for the compositor's reply before opening windows, and keeps the
connection if none comes, so a compositor busy at that moment still registers
it when it catches up. This works without the shell; older Aizome apps and
Genkan retain their app-ID compatibility fallback.
The `aizome-comp` `keys` regression launches a real kit app with
`org.example.Test`, checks that ❖Z performs its menu action and F10 reaches
the menu bar, then checks an ordinary client using the same ID still gets Ctrl.

```sh
nix develop .#aizome -c cargo test --locked --manifest-path desktop/aizome/Cargo.toml -p aizome-comp --test keys
```

### Tansu and removable Btrfs compression

Aizome sets UDisks's `btrfs_defaults` to `compress=zstd:1`, matching Genkan's
installed root filesystem. Tansu delegates formatting and mounting to UDisks;
compression is enabled when the volume is mounted, not by `mkfs.btrfs`. The
policy also applies to Hako mounts and persists across unmounts and reconnects.
It affects new writes on existing Btrfs volumes, without recompressing old data.

Administrators can override
`services.udisks2.settings."mount_options.conf".defaults.btrfs_defaults`.
UDisks continues to honor explicit `/etc/fstab` entries and its per-device
overrides. Other filesystem types retain their existing mount defaults.

`nix build .#aizome-checks.tansu-compression` checks the evaluated module's
default and administrator override, then uses real UDisks Format/Mount calls
on a disposable VM disk. It checks `compress=zstd:1`, actual zstd extents,
remount persistence, and a subsequent ext4 mount. This is a storage-policy
component check, not a Tansu GUI or ISO installation qualification.

### Aizome's builds

An edit to Aizome compiles Aizome's crates, not the hundreds of third-party
crates under them. `desktop/aizome/nix/workspace.nix` gives the packages
built from Aizome's workspace (`aizome`, Yukimi's app `aizome-yukimi`, and
`hotaru`) a `dependencies` derivation each. It runs the package's own Cargo
commands, its check phase's test builds included, over a copy of the
workspace in which every first-party crate is its manifest and empty
targets (`workspace.stubs`), then saves the target directory without those
stubs. That copy changes with `Cargo.lock`, the manifests, the toolchain and
the package's inputs and flags, never with Rust source. The package unpacks
the saved directory before its build, and Cargo finds the third-party
crates fresh and compiles the first-party ones. The crates are vendored once,
from the lockfile alone (`workspace.vendor`).

The two derivations share every attribute that reaches Cargo: the commands,
profiles, features, wrappers, inputs and environment. Two things differ by
nature and are evened out. Stdenv seeds the C compilers with each
derivation's own hash, which bindgen's build script watches, so both builds
use a fixed seed (`workspace.sameEnvironment`). cargoSetupHook copies the
vendored crates into each build afresh, so the package dates them back
before Cargo looks (`workspace.restoreTarget`). Any other difference would
make Cargo compile the dependencies again inside the package, which would
still build but lose the gain silently. So each package's build and its
tests end by looking at what Cargo wrote since the dependency build's
crates were restored (`workspace.onlyFirstParty`): a third-party library or
build script newer than that fails the build and names the crates. After
changing a package's build, that failure says the two derivations differ in
something Cargo fingerprints; even it out in both, as `sameEnvironment` does.

Cargo keeps what it compiled for a package, its fingerprints and build script
runs in `<profile>/build/<package>/<hash>/` (since Cargo 1.100; `deps/` and
`.fingerprint/` before), and both steps read that layout. A stub left in the
saved directory would be restored as its crate, compiled and up to date, since
the real source is dated 1970: the package would build the empty stub and
fail only in its tests, which then find none of the crate's modules. So a
dependency build that finds no first-party stub to leave out — or a package
build whose `onlyFirstParty` check matches no compiled crates under that
layout — fails, saying Cargo's layout changed. Read the new layout from a
small workspace built with the pinned Cargo, then change `saveTarget` and
`onlyFirstParty` together.

A derivation that overrides the package to run a Cargo command of its own
shares nothing with the dependency build. The VM checks' test binaries
(`encrypted-volumes-fixture.nix`, `loop-images-fixture.nix`) are such: they
clear `preBuild` and `postBuild`, so nothing is restored or compared, and
turn off the package's check phase, which tests the compositor they don't
build.

Yukimi's app is a package of its own (`desktop/aizome/nix/yukimi.nix`), and
`hotaru` builds from a source with only its crates real. `workspace.withCrates`
keeps the real source of the crates a package builds and every first-party
crate they reach by path (dev-dependencies too, for its tests), with stubs
for the rest. Every desktop has Yukimi, so an edit to the compositor or an
Aizome app Yukimi doesn't use no longer changes Tatami's, Plasma's, GNOME's
or the other desktops' systems and VM checks. Aizome's package links
Yukimi's for its session.

This is written on Nixpkgs' `buildRustPackage` rather than crane: Aizome's
build runs two Cargo commands with different profiles and wrappers and its
checks build chosen test targets, so crane's dependency commands would be
replaced anyway, and the Git dependencies keep their hashes in
`cargo-output-hashes.nix`.

Measured on wx-workstation on 2026-11-03, with CI's `cores = 16` and the
host's 1-minute load between 20 and 60:

| Build | Before | After |
| --- | --- | --- |
| `aizome` after an edit to the compositor | 574 s | 243 s (448–458 s with 16 jobs) |
| its dependencies, after a `Cargo.lock` or Nixpkgs change | (in the above) | 154 s, then `aizome` in 247 s; a 1.06 GB zstd archive |
| Yukimi's app (dependencies, then the app) | (in `aizome`) | 61 s, then 60 s |
| `hotaru` (dependencies, then the package and its tests) | one build | 32 s, then 123 s |

The package compiles 64 first-party units and no third-party crate.
Aizome's own crates are most of its build: two dozen applications, each
linked with thin LTO. That step scales with Cargo's jobs (280 s with 16,
142 s with 32, 86 s with 64; the dependency build gains 30 s), so the
`release-lto` build runs 64 jobs, or the builder's `cores` when that is
higher, never more than its processors. Builds with 16, 32 and 64 jobs gave
the same bytes. Evaluating `aizome`'s derivation takes as long as before
(1.5 s).

An in-place comment in a compositor crate, or in `aizome-apps`, changed 22
of the flake's 93 checks before and 9 after: the six with Aizome in their
systems (`aizome-login`, `aizome-ibus`, `aizome-greeter-desktops`,
`genkan-keyboard`, `mpv-software`, `tuning`) and the three that stamp the
revision (`site`, `aizome-site`, `template-lock`). The network, display,
activity, Plasma login, session environment, update and Yukimi checks no
longer change, nor do the `hotaru`, `yukimi` and `yukimi-discover` packages.

Command bindings, Settei's list of commands on keys and Koe's
executable-name migration share `aizome_config::bindings::SpawnCommand`. The
grammar is `spawn` followed by whitespace-separated arguments, with no shell
expansion or quote processing; migrations edit the parsed executable and
serialize representable arguments. The shell's carried notification state has
an explicit version. Only unversioned history uses the old keyboard-offer text
recognizer: nothing posts those offers any more, so versioned notifications
are never judged by their wording.

Ananicy's build-time rule filter parses JSON records and matches their decoded
`name` fields. Surviving records, comments and malformed upstream lines stay
unchanged, except a malformed line that still begins with a removed name's
record (one followed by a comment, say): Ananicy might apply it, so the build
fails instead. `checks.x86_64-linux.tuning-policy` builds the filtered provider
and runs its regression tests alongside the scheduling policy tests.

The shell observes application launch attempts through `aizome-sys`:
process creation and exit are separate events, and only a compositor window
event confirms that a window opened. D-Bus acceptance and successful
single-instance handoffs keep their narrower meaning. Desktop-entry launches
and commands launched by the shell share this path. Raw compositor `spawn`
bindings and processes started from terminals remain outside it.
Toolchest ▸ System ▸ Application Launches shows the last 64 attempts; early
failures and unconfirmed graphical launches offer Show Details. The shell
also exposes outcomes through `aizome-shell msg state`; `aizome-shell msg
'{"request":"open","what":"launches"}'` opens the same details window.

Each observed launch writes directly to journald with a unique
`SYSLOG_IDENTIFIER=aizome-launch-…`. The details window queries that exact
identifier on a worker, capped at 200 entries and 64 KiB with a five-second
deadline. Its **Open in Logs** runs `aizome-nisshi --launch` with
that identifier, through the same observed launch path. It never displays other attempts' output, captures the user's
environment, or pipes application output through the shell. The latter
preserves application lifetime when the shell is replaced. Accepted D-Bus
activation may have no output here because the bus owns that process.
History is bounded in memory and resets with the shell; the journal keeps
output according to its own retention. Failure details are local to the
user and are copied only on request.

The Aizome package's mandatory check phase runs the shell and system-library
unit tests, including delayed process failure, literal command arguments,
notification actions, details rendering and handoffs. For focused checks:

```sh
nix develop .#aizome -c cargo test --locked --manifest-path desktop/aizome/Cargo.toml -p aizome-sys -p aizome-shell --lib
nix develop .#aizome -c cargo build --locked --manifest-path desktop/aizome/Cargo.toml -p aizome-shell
nix develop .#aizome -c cargo test --locked --manifest-path desktop/aizome/Cargo.toml -p aizome-shell --lib journal_output_is_isolated -- --ignored
nix shell --inputs-from . nixpkgs#python3 nixpkgs#grim -c python3 desktop/aizome/scripts/test-startup.py \
  --shell desktop/aizome/target/debug/aizome-shell --evidence .work/startup-evidence
```

The journal check writes only uniquely identified fixture output. The last
command uses the named shell with installed Aizome and Koe (override
`--compositor`, `--ctl`, `--koe` for other binaries), private home and runtime
directories, and disconnected session/system buses. It launches a delayed
failure and a missing program through the real palette, checks that stderr
is visible in Details, then opens a real Koe window without enabling
dictation. Its screenshots and JSON identify component evidence, not an ISO
or physical-hardware qualification.

Only the udev compositor without `--no-session` may publish the shared
systemd/D-Bus activation environment, start `aizome-session.target` or send
notifications (unless `AIZOME_NOTIFY=1`). Headless and nested compositors
keep their display and IPC addresses local to their children, including
when launched by systemd, and their shells take the notifications and
status-item watcher names only when free or from the shell they replace.
Service readiness remains independent: headless `Type=notify` services can
report ready, and `--no-session` suppresses readiness on every backend.

The package check phase runs `aizome-comp-process-tests`'s
`session_environment` against the headless compositor the package installs,
as built, using pixman, private directories, disconnected buses and recording
stand-ins for the environment/target commands. That crate depends only on
`aizome-ipc`, so the check never rebuilds the core with `aizome-comp`'s test
dependencies (which would change its symbols). It covers direct launches,
`INVOCATION_ID`, `NOTIFY_SOCKET`, explicit `--no-session`, and the environment
received by both the shell and the command after `--`. It requires no GPU or
live login session. The package runs it with a deliberately long `TMPDIR`;
its runtime sockets use a short private directory under `/tmp`. The tests are
ignored unless asked for, since they need `AIZOME_TEST_COMPOSITOR` to name a
built binary. Build the compositor and run them with:

```sh
nix develop .#aizome -c sh -c 'cd desktop/aizome && cargo build --locked -p aizome-comp -p aizome-comp-logic && AIZOME_TEST_COMPOSITOR=$PWD/target/debug/aizome cargo test --locked -p aizome-comp-process-tests -- --include-ignored'
```

The line between the login session and the rest is unit-tested too:
`aizome-comp-core`'s `session` tests cover the order the login compositor
exports, reports `READY=1` and starts `aizome-session.target`, and
`aizome-sys`'s `statusnotifier` and `aizome-shell`'s `shell` tests cover which
bus names a headless or nested shell may take.

The performance harnesses in `tests/performance/{why-desktop,why-toolkits,design}`
own private session buses. Their `aizome_session.py` shell wrapper publishes
the compositor's child environment to that private bus before starting the
pinned shell, including `DISPLAY` when Xwayland is enabled. It checks the bus
address and never imports into the systemd user manager. Test the wrapper's
real D-Bus activation, without a GPU or desktop, with:

```sh
nix shell --inputs-from . nixpkgs#python3 nixpkgs#dbus -c python3 -m unittest discover -s tests/performance -p test_aizome_session.py -v
```

Aizome's session launcher owns desktop cleanup even when logind terminates
only the login scope, as Yukimi's Sign Out does. The compositor runs in the
user manager, outside that scope; HUP, INT and TERM must therefore stop the
graphical session and clear its imported environment before the launcher
exits. Its `systemctl --wait` runs asynchronously so the shell can handle
signals immediately; cleanup terminates and reaps that client before stopping
the session, including when it has not yet submitted its start request.
The launcher holds a per-user runtime lock through startup and cleanup, and
refuses active, activating or deactivating services left by older launchers.
A rejected duplicate login never installs cleanup traps. A launcher killed
where no trap runs releases the lock with its death: `aizome-session-watch.service`,
waiting on that lock in the user manager, then ends the session in its place
(`aizome-session --end-session`). The launcher removes the variables it
imported, and `aizome.service` removes the compositor's in `ExecStopPost=`,
however the compositor stops; a unit test in `aizome-comp-core` keeps that list
equal to what the compositor exports. Before a session, the launcher resets
only the failed units bound to the session targets. See the
[orphaned-session incident](docs/incidents/2026-10-28-aizome-orphaned-session.md).
The [session lifecycle review](docs/aizome-session-lifecycle.md) records the
effective logind policy, the distinction between service uniqueness and
launcher ownership, how the session ends and who removes which variables, the
remaining supervision issues, and the requirements for a replacement.

`nix build .#aizome-checks.session-launcher .#aizome-checks.session-launcher-systemd .#aizome-checks.greeter -L`
checks the launcher with isolated service stand-ins, startup/cancellation
ordering with real systemd and a stand-in compositor in a disposable VM,
then real logind termination and password login in the graphical greeter VM.
The systemd fixture also uses a stand-in FileManager1 bus owner with Hako's
shipped unit: it must be ready before autostart and stop at logout. Once
another desktop's graphical session has started, the provider must still be
inactive, and Aizome's D-Bus activation files, installed by both of the
module's routes, must not make FileManager1 activatable. The module's own
unit settings are not part of that fixture.
The startup check gates requests both before submission and before compositor
readiness, rejects overlapping launches and verifies subsequent login. It also
kills a running launcher with SIGKILL, and kills a launcher's process group
while a compositor slow to stop holds its cleanup open; the watch must end each
session, refusing a login meanwhile. After every session the user manager's
environment must equal its environment before the first one, and a login must
reset a failed unit bound to the session but not an unrelated one.
The greeter VM keeps the user manager alive, checks that the old desktop
ends and that the user manager's environment is back to its state before the
first login, and logs the same user back in. These are component checks; they
do not qualify an ISO or physical suspend/resume. A user manager that dies
takes the session, and the watch, with it.

`aizome-checks` holds Aizome's own VM checks, under the names its flake gives
them: 33 on 2026-11-22, listed by
`nix eval .#aizome-checks --apply builtins.attrNames`. They are in
`legacyPackages`, not `checks`, so `nix flake check`, pull requests and the
nightly don't run them. They run on `main`, after every push to it and once a
day, in a workflow of their own that holds nothing back
([Aizome's VM checks on main](#aizomes-vm-checks-on-main)); run the ones a
change touches before merging it. Sekka's own Aizome checks (`aizome-login`,
`aizome-automatic-login`, `aizome-greeter-desktops`, `aizome-ibus`,
`aizome-ibus-policy`) still run with the others.

Three of them log in with a password or read the keyring: `greeter`,
`greeter-x11` and `network-auth`. Their VMs are built from Nixpkgs with Sekka's
gnome-keyring fix (`nix/overlays/gnome-keyring.nix`), which Sekka's systems get
from `modules/gnome-keyring-fixes.nix`. Nixpkgs' daemon aborts when a client's
first call comes before the daemon has recorded the client, and the keyring is
locked from then on; `greeter` then timed out waiting for it to unlock, in 5
of 192 runs started 64 at a time. The fix is the checks' package set
(`keyringPkgs` in `desktop/aizome/nix/default.nix`) because a check's VM takes
no overlay from a module. Aizome's module sets none, so a system that uses the
module without Sekka's runs Nixpkgs' daemon.

The package version is a plain `0.1.0`. Aizome's flake added its own revision
to it. Inside Sekka that revision would be Sekka's, and every Sekka commit
would rebuild Aizome. The source hash already tells the builds apart.

The workspace builds against Sukumo, Aizome's toolkit, in
`desktop/aizome/sukumo` ([Sukumo](#sukumo)).

The catalog's Uta, from [bitemyapp/uta](https://github.com/bitemyapp/uta),
depends on `aizome-kit` by path, and Sekka builds it against the kit here
and Sukumo (`nix/uta.nix`), with Uta's own `Cargo.lock`. A change to the
interface or dependencies of the kit or Sukumo must keep
`nix build .#uta` building; the `applications` check builds it too. Uta's
source holds only the kit's and Sukumo's crates, so a crate the kit comes to
depend on joins the list in `nix/uta.nix`.

That `Cargo.lock` lives in bitemyapp/uta, at the revision `flake.nix` pins,
and Nix vendors exactly the crates it names. A kit or Sukumo change that adds
or bumps a crates.io dependency, or gives the kit a new path crate, therefore
breaks `.#uta` until Uta's lock is regenerated and re-pinned, even though
nothing in Sekka's own locks is wrong. `.#uta` is built by the cache
workflow's and the nightly's first step, by `nix flake check` and by
`push-cache`, so a broken Uta stops publication for that push to `main` and
holds `nightly`, with every other input update, until it is fixed. Build
`.#uta` before merging a kit or Sukumo change. When it fails, re-pin Uta in the
same pull request.

Re-pin from a `sekka` branch of bitemyapp/uta, never from its `main`. Uta's
own flake builds against Aizome's former repository with the same
`Cargo.lock`, and a lock regenerated against the kit here need not build
there. The first time, create `sekka` from the revision `flake.nix` pins.

1. In a scratch directory, put a checkout of bitemyapp/uta's `sekka` branch at
   `uta/` and this worktree's `desktop/aizome` at `aizome/` beside it (a
   symlink works), which is the layout Uta's path dependency
   `../aizome/crates/aizome-kit` and its `nix/package.nix` expect.
2. In `uta/`, inside this worktree's `nix develop .#aizome` shell, run
   `cargo update --workspace`, which adds what the kit and Sukumo now need
   and leaves the other locked versions alone, check that
   `cargo build --locked` works, and commit and push `Cargo.lock` (with any
   source change Uta needs) to `sekka`. Cargo applies only the `[patch]`
   sections of the workspace it builds, Uta's: a patch the kit or Sukumo
   relies on in `desktop/aizome/Cargo.toml` must be repeated in Uta's
   `Cargo.toml`.
3. Put the new `sekka` revision in `inputs.uta.url` in `flake.nix`, run
   `nix flake update uta`, update the pin in `docs/applications.md`, and build
   `.#uta`, `.#checks.x86_64-linux.uta-rustypipe` and
   `.#checks.x86_64-linux.uta-installation`.

To move to a newer Uta, merge its revision into `sekka` and run steps 2 and 3.
Sekka's lock reaches Uta's `main` only together with a change to Uta's flake
that builds it against the same kit, made and built in Uta.

With RustyPipe, Uta's build is GPL-3.0-only. `share/doc/aizome-uta` holds
RustyPipe's and EJS's notices and a `SOURCE` note naming Uta's repository,
revision and narHash, and where Sekka's recipe lives. The note leaves out
Sekka's own revision, which would rebuild Uta on every Sekka commit; it points
to the `sekka` input of an installed system's `/etc/nixos/flake.lock`
instead. `uta.source` links the exact sources it was built from: the pinned
Uta source (with its vendored, patched RustyPipe), the kit and Sukumo fileset
from `nix/uta.nix`, that recipe, and its packaging patches. The MPRIS test waits
for bus-name ownership before creating its caching proxy: zbus retains an
initial `ServiceUnknown` error, so polling that proxy cannot recover from
asynchronous registration. The existing readiness deadline and cache-update
assertions remain in place.
`push-cache` publishes `uta.source` beside `uta`, so the cache that serves the
binary also serves its source; the crates.io sources are named, by checksum, in
Uta's `Cargo.lock`. `checks.x86_64-linux.uta-rustypipe` runs
`aizome-uta --version` in the build sandbox to confirm RustyPipe is enabled,
and checks the notices, the note and the source links. The workflows only
build Uta: no Uta code runs in a job that holds the cache's secrets.

Uta is an optional download in Genkan and Yukimi, with RustyPipe enabled. Its
catalog `preload: false` excludes it from `application-cache` and the ISO's
application closure lists; it remains in the free-application systems published
to the binary cache. New catalog entries preload by default. Keep the two
policies separate: catalog availability does not require offline media inclusion.
Run `nix build .#uta .#checks.x86_64-linux.uta-rustypipe .#checks.x86_64-linux.uta-installation
.#iso-checks.application-cache` after changing the pin or preload policy. This
checks the package, package selection and evaluated ISO contents; it does not
certify an ISO boot or installation. Because the ISO doesn't carry Uta, installing it from that ISO
needs the network and a cache.sekka.computer entry for the exact Uta that
ISO's revision builds; otherwise Genkan compiles it in the live session. ISO
qualification checks that entry first
(`.agents/skills/sekka-iso-qualification/references/prepare.md`).

Aizome's `just` recipes and `aizome-dev` enter the worktree's
`nix develop .#aizome` shell, including when called from a different Nix
shell. Without `--checkout`, `aizome-dev` uses `$AIZOME_CHECKOUT`, then the
current Sekka worktree, then `~/work/sekka/desktop/aizome`. `--checkout`
accepts either the Sekka root or its Aizome component. `CARGO_BUILD_JOBS`
can limit build concurrency without changing the core's ABI.

Yukimi has one native interface in `desktop/aizome/apps/yukimi`, used by
Aizome, Tatami and the other desktops. `apps/yukimi` keeps the privileged
helper, CLI and canonical backend libraries in its separate Cargo workspace.
Aizome's build exposes a `yukimi` runtime output containing only the window,
launcher, desktop entry and icon; the main output links to it. The root
`yukimi` package combines that output with the independently built helper.
Tatami therefore does not retain Aizome's compositor, shell or other apps.
The `yukimi` and `aizome-yukimi` commands launch the same app, with Aizome's
Archivo and IBM Plex Mono fonts available even outside its session.

Wayland sessions launch directly. On X11, the launcher opens a private Weston
X11 window with its kiosk shell and software renderer. Weston follows the
app's lifetime; closing either window ends the nested session. This adds
another process and buffers only on X11. `programs.yukimi.*`, `sekka-update`
and the helper's Polkit action remain compatible. The app uses bundled SQLite;
the helper workspace uses system SQLite. Slow reads and changes stay off the
interface thread, and only the authenticated helper changes the system.

Aizome's package still copies only its component (with Sukumo), shared backend
and workspace manifest. Helper-only changes do not rebuild the window.
`aizome-dev watch` includes the shared backend. Component GUI checks run with
`nix build .#checks.x86_64-linux.yukimi-tatami` and
`nix build .#checks.x86_64-linux.yukimi-x11`; these are not ISO qualification.

Yukimi's own catalog and Genkan's catalog record availability against the
target system and the package source each entry actually installs from. The
shared resolver in `apps/yukimi/nix/catalog.nix` checks platform metadata,
broken packages, missing packages and required applications. It builds
nothing and follows the policy of the Nixpkgs the packages come from: broken
or unsupported packages are offered only where that Nixpkgs allows them
(`allowBroken`, `allowUnsupportedSystem`). Yukimi keeps unavailable cards
visible with a reason; the helper refuses new unavailable catalog selections
before editing configuration, while allowing existing entries to be removed.
Older system metadata retains its previous catalog behavior until the next
successful system update.

Systems read Nixpkgs' metadata only. Instantiating every catalog package as
well took a reference Aizome system's evaluation from 8.6 to 15.9 s of CPU
and its peak memory from 2.1 to 3.7 GB, and it met Nixpkgs' policy, so
systems refusing unfree packages reported those as unsupported. Wrappers
whose metadata claims more than their dependencies support list their
`platforms` in the catalog instead: Steam and Heroic bring 32-bit x86
libraries, and Lutris brings the x86-only libstrangle. An application whose
package pulls in an unfree one is marked `unfree`, as Lutris is for Steam's
runtime.

Genkan's Steam is the one NixOS's `programs.steam` builds: that module takes
the catalog's package, adds the system's fonts and graphics libraries to its
root filesystem, and installs the result. The catalog's `steam` therefore
resolves to the module's package (`fromPrograms` in Genkan's
`applications.nix`, and in `nix/applications.nix` for the media's lists and
offline cache), not to the plain package beside it. With both installed, the
plain one won every file and the module's was assembled on each machine and
linked nowhere, so no cache could have it and
`scripts/check_cache_coverage.py` refused the system.
`checks.x86_64-linux.applications` holds a system to one Steam. That root
filesystem follows each system's fonts and graphics packages, so Sekka's
cache has the published system's (Plasma, without NVIDIA's driver) and a
system that differs assembles its own: it links files and compiles nothing,
in 4 s on the builder.

Genkan's entries with a `source` (the AI assistants, oh-my-pi, Superluminal,
Tracy, Uta and Kakehashi) are decided by their `platforms` lists alone, which
Genkan's tests require. All but Kakehashi, Sekka's own, come from other
repositories, and reading their packages would fetch and evaluate those
sources and two more Nixpkgs revisions on every system, whatever was picked. From a fresh
store, a reference installation's evaluation (Aizome and Firefox) then
downloaded ten more flake sources, 0.8 GB that the live session keeps in
memory, and took 7 s longer. Without reading them it fetches exactly the
sources it does without resolving the catalogs, and its peak memory (2.4 GB)
and allocations stay within 1% of that. Uta remains available when selected,
with `preload: false` keeping it off the ISO's offline application cache.

`checks.x86_64-linux.application-platforms` keeps the lists and flags honest.
It resolves both catalogs for x86 and ARM Linux as systems do, with the
packages of entries with a `source` set to abort the evaluation if read, and
again with every package read and instantiated
(`programs.yukimi.instantiateCatalogs`, an internal option). It fails when a
system would offer something that doesn't instantiate, or when an application
needs unfree packages that a system refusing them would not be warned about.
It also checks that each catalog follows the Nixpkgs its packages come from:
Yukimi's own the system's, and Genkan's `applicationPkgs`, which installed
systems configure apart from `nixpkgs.config`. Its Sekka packages come from
`catalog.packagesFor` in `nix/components.nix`, the definition that also gives
systems theirs (x86_64-linux's today). Nothing is built. This is component
evaluation coverage, not an ISO or hardware qualification.

The [October 2026 resource comparison](docs/test-results/yukimi-unified-2026-10-27.json)
records three trials of each frontend in a private GPU-backed Tatami compositor
on Intel integrated graphics, plus a Tatami-only software-rendered VM with no
Aizome session. At 2560 × 1600, scale 2, the animated Overview's median app PSS
was 87.3 MiB for GTK and 64.9 MiB for native Yukimi. App CPU was 7.3% and 3.9%
of one logical core; compositor CPU was 1.5% and 2.7%. Render-engine activity
was 2.7%/1.8% for GTK/the compositor and 0%/3.3% for native/the compositor.
The native app draws into shared-memory buffers; the compositor still uses
the GPU. On Installed, app PSS was 93.2/65.7 MiB and app CPU 0.4%/0.0%.
Including compositor changes and subtracting each trial's empty compositor,
Overview added a median 84.2 MiB PSS for GTK and 66.7 MiB for native Yukimi.

This GPU has no dedicated VRAM. Overview's resident GTT buffers were
123.0/202.3 MiB for GTK/the compositor and 0/158.4 MiB for native/the compositor.
Shared buffers overlap between processes: these are not additive private
allocations or extra amounts to add to PSS. The isolated VM's app PSS was
306.3/28.3 MiB on Overview, confirming that native Yukimi does not require
another Aizome app to keep its RAM cost low; software rendering accounts for
much of GTK's higher VM cost. Startup, cold package indexing, discrete GPUs
and a physical Tatami login are outside these measurements.

The standalone uncompressed runtime closure grew from 896.2 to 1058.4 MiB,
including Weston for X11. Copying only the eight bundled font files avoids
retaining 382.3 MiB of unused font families. These are store sizes, not RAM or
the incremental size of an already installed Tatami system. Builds and VM
checks ran on `wx-workstation`; hardware sampling used the exact built ELFs.

The shared backend's Aizome completion check uses the local
`desktop/aizome/crates/aizome-ipc` protocol crate. The helper package includes only
that crate and its workspace manifest from Aizome, plus the session launcher
used by its environment-record regression. Keep these inputs narrow rather
than copying the whole desktop into the helper build. The frontend performs
session inspection without helper privileges; the helper's system-only check
never connects to a compositor or follows a user's PATH. See
[reload and completion advice](desktop/aizome/docs/reload.md#yukimis-update-advice)
for the evidence used and remaining limits.

History deletes system generations, one from its opened row or any set
ticked together, with `yukimi-helper delete <n>... [--collect-garbage]`,
under the same polkit action as Yukimi's other changes. Generation numbers
need not be consecutive: `nix-env --delete-generations` takes any list. The
helper takes only plain generation numbers (digits, no sign or leading zero,
each once) whose `/nix/var/nix/profiles/system-<n>-link` is a link to a
store path, and refuses the whole request if it names the generation the
profile selects for the next start, the running system or the one the
machine started with; the GUI offers boxes only beside the others. It commits
first, then deletes the links with `nix-env --delete-generations`, removes
their kept configurations, and makes the boot menu again with the selected
system's `switch-to-configuration boot`, as `clean` does, so no boot entry is
left for a generation whose files are about to be collected. Only then, and
only with `--collect-garbage`, it collects garbage, which may be stopped.
Without it the space comes back at the next clean-up (or Nix's own collection
below `min-free`). The result reports the estimate it made beforehand, as
root, and, measured with `statvfs` around the collection, what came back.
Nix deletes its 8 MiB reserve (`gc-reserved-space`, `/nix/var/nix/db/reserved`)
as a collection starts and makes it again when it next opens the store, so
the helper has Nix open the store before measuring; without that, the VM
check saw 8 MiB more come back than stays free.

Yukimi used to show each generation's closure: everything it needs, about 26
GB per generation on ganymede, nearly all of it shared with the generations
beside it and the running system. What deleting one frees is far less, and
isn't its NAR size either. Read-only on ganymede on 2026-11-03, generation 50
showed 26.2 GB; only 13 store paths were its own, 7.5 MB as NAR and 54.1 MB on
disk (its `system-path` and `etc` are thousands of symbolic links, each a 4
KiB block). Generation 56 showed 28.9 GB and had 2.33 GB as NAR, 2.82 GB on
disk; generation 48 showed 30.6 GB and had nothing of its own, since a
`result` link held its build.

`yukimi_system::reclaim` takes every root the collector has from
`nix-store --gc --print-roots`, which through the daemon includes, for any
user, what running programs use (as `{censored}`) and indirect roots in
places the user can't read, and keeps what they keep under `keep-derivations`
and `keep-outputs`. A path counts for a set of generations when no other root
keeps it and no generation link outside the set does. `yukimi_store::usage`
measures those paths and the current garbage with `lstat`: `st_blocks` for
every file, directory and symbolic link, each hard-linked inode once, and
freed only when the set holds all its links but the store's own in
`/nix/store/.links`. On Linux Nix's optimiser links identical symbolic links
as well as files, so in an optimised store a generation's `system-path` and
`etc`, links like the running system's, cost it next to nothing; counting
them as its own overestimated the VM check's first run by 111%. A
generation's figure is what deleting it alone frees beyond the garbage. The
generations ticked in History are priced as one set (`Freeable::together`,
off the interface thread, again whenever the selection or the measurement
changes), which adds what only they share: generations next to each other
share most of what they have, such as the packages a later update replaced,
so the set's figure can be far more than theirs added up. `Freeable` keeps
the `Store` it was measured from for this, since a store read since numbers
its paths differently. Clean Up's is the garbage plus what
`nix-env --delete-generations <n>d` would delete (`generations::older_than`
keeps the generation that was in use at the cutoff, as Nix does). The
Storage page's composition stays in NAR sizes, now counting a path shared
with a profile or project as theirs, so "Older generations" is what only
they keep. `yukimi-helper estimate <n>...` prints the same estimate as JSON,
for anyone, with the closure Yukimi used to show beside it. The GUI measures
after the store is read, in the background, and not for another system's
`/etc`.

The estimate can't promise: Btrfs reports blocks before compression
(Genkan mounts Btrfs with `compress=zstd:1`), so less can come back there;
blocks a snapshot or reflink shares stay; a program started, or a root
added, from those paths before the collection keeps them; an unprivileged
reading of the store database may lag its write-ahead log; and in an
optimised store, a file whose one other link is an unoptimised live path
counts as freed. Nix's own "freed" line adds up file sizes, not blocks, and
counts files with two links as freed, so it differs from both (8.0 MiB for
the 10.4 MiB the VM check's generation 3 gave back).

`nix build .#checks.x86_64-linux.yukimi-generations` boots a VM from its own
ext4 disk (`useBootLoader`, systemd-boot) with five more generations built
beside it, the newest selected for the next start, each with incompressible
data, 300 small files, a copy of a running-system file and a file it shares
with another generation; generation 3 also has a path a user's profile
keeps, one a running program uses and one generation 4 shares, and 4 and 5
share a path nothing else has. After optimising and collecting garbage, it
checks the helper's refusals, deletes 3 with `--collect-garbage` and 2
without (then cleans up), then 4 and 5 together with `--collect-garbage`,
and compares the space `statvfs` sees come back with the estimate, as root
and as an unprivileged user, along with the profile links, boot entries and
kept configurations left. On 2026-11-03, on wx-workstation,
generation 3 gave back 10,956,800 bytes and the estimate was 10,956,800, the
same as root and as `demo`; Yukimi would have shown its 1,844,249,032-byte
closure (+16,732%), and the NAR size of what only it had, 19,510,448 bytes,
was +78% (its links and the files it shared with other generations are
hard-linked in an optimised store). Generation 2, deleted and then cleaned
up, gave back 8,847,360 bytes for an estimate of 8,859,648 (+0.14%). On
2026-11-06, on wx-workstation, generations 4 and 5 deleted together gave back
33,505,280 bytes for an estimate of 33,492,992 together (−0.04%); their two
figures alone add up to 30,334,976 (−9.5%), short by the path only they
shared. Generations 3 and 2 matched as before (10,969,088 for 10,969,088;
8,859,648 for 8,871,936).

Shiori, Aizome's PDF reader (`desktop/aizome/apps/shiori`), draws pages, and
reads their text, links and the outline, with hayro (Apache-2.0 OR MIT), a
PDF renderer in Rust, from [bitemyapp/hayro](https://github.com/bitemyapp/hayro)'s
`aizome-perf` branch. The fork is about twice as fast as PDFium over the
pdf.js corpus and gives an encrypted document's permissions
([record](docs/test-results/hayro-fork-2026-10-28.json)). Shiori's
`Cargo.toml` pins it by revision; it brings bitemyapp/zune-image's
`scaled-idct` zune-jpeg (pinned by `Cargo.lock`), and Aizome's workspace
patches moxcms to bitemyapp/moxcms's `gamma-table-cache-0.8`
(awxkee/moxcms#209). Each git dependency has a hash in `cargoLock.outputHashes`
in `desktop/aizome/nix/package.nix`. To move the fork, push it, change both
revisions in Shiori's `Cargo.toml`, run `cargo update -p hayro`, and put the
new `nix-prefetch-git --url https://github.com/bitemyapp/hayro --rev REV
--fetch-submodules` hash in `outputHashes`.

The zune-core and moxcms entries in the `[patch.crates-io]` of
`desktop/aizome/Cargo.toml` aren't Shiori's alone: Cargo applies a patch to
the whole workspace. Everything that reaches `image` builds it against the
forks: the compositor (`aizome-comp`, `aizome-comp-core` and
`aizome-comp-logic`, through Sukumo's `sidestep-ui` and `sidestep-engine`),
`aizome-kit` the same way, and so the shell and every app (Hako and Shashin
use `sidestep-engine` directly too, and Shashin `image`). `image` still
decodes JPEGs with crates.io's zune-jpeg, compiled against the forked
zune-core, and manages colour with the forked moxcms. Sukumo's own
workspace has its own `Cargo.lock` and no patch. A change to either fork
can change how wallpapers, icons and thumbnails decode, so moving one needs
Shashin's tests, the `aizome` package's check phase and a look at a
session, not only Shiori's tests:

- zune-core is named by its branch, `scaled-idct`, as hayro names its
  zune-jpeg, so a plain `cargo update` moves both (one repository) to the
  branch's head. Choose the commit with `cargo update -p zune-core
  --precise REV`, and replace the zune-image hash in `outputHashes`.
- moxcms is pinned by `rev`: change it, run `cargo update -p moxcms`, and
  replace its hash.
- The moxcms patch only saves work (its tables are the same), so dropping
  it with its hash costs Shiori time on ICC-based and Lab colour, nothing
  else; it can go once awxkee/moxcms#209 is released.
- The zune-core patch can go only once hayro's zune-jpeg and `image`'s
  agree on a zune-core Nix can vendor, as it can't hold two crates of one
  name and version: the fork's work released and hayro's fork moved to
  it, or the fork's zune-core given a version of its own.

Only the worker process, `aizome-shiori --worker`, one for each open
document, runs hayro: a document can panic it or keep it busy, and the
SIMD decoding Shiori turns on (hayro-syntax's `unsafe` feature) runs
`unsafe` code on the document's bytes. A panic costs the job it was on (a page it was drawing shows as
unreadable at that size; one whose text it was reading has none); the
reader restarts a worker that dies or spends too long on a page, and
refuses a drawing it couldn't have asked for (too large, or of a page the document hasn't). Fonts a document names but doesn't carry come from hayro's built-in
Foxit fonts, except Chinese, Japanese and Korean ones, which the worker asks
fontconfig for. Its tests start real workers over generated documents and a
qpdf-encrypted fixture:

```sh
cargo test -p aizome-shiori
cargo test -p aizome-shiori --release --test budget -- --nocapture
cargo run --release -p aizome-shiori --example corpus -- DIR
nix build .#aizome-checks.shiori -L
```

The last runs the packaged reader in an Aizome VM, including a worker
killed and replaced.

The engine evaluation (PDFium against hayro over the pdf.js corpus, and
why MuPDF and Poppler were ruled out by licence), the fork's work, and the
reader's design are in [Shiori's notes](desktop/aizome/docs/shiori.md).

Chanoma (`desktop/aizome/apps/chanoma`), the family television, comes
with Aizome (`programs.aizome.chanoma.enable`, on unless turned off): the
package builds it into a `chanoma` output of its own, and the module
adds it with its libretro cores (snes9x and Genesis Plus GX, unfree but
redistributable, only where the system allows them), OpenBIOS, a free PlayStation BIOS
built from source (`desktop/aizome/nix/openbios.nix`, the `psx-openbios`
package), and libretro-database's game databases for its systems (CC
BY-SA 4.0, fetched file by file at a pinned commit:
`desktop/aizome/nix/chanoma-metadata.nix`). So all of that is in every
installed Aizome system and on the installation media, and the free
systems `push-cache` publishes carry it for updates to download: 173 MiB
of store paths, uncompressed (2026-11-22, Aizome's module alone). The
module copies each core library into a separate store path. The free
and unfree configurations share these paths, so an update can download
the patched Play! core from the free system's closure. The combined
directory links to the libraries without pulling in RetroArch and Qt. Where unfree packages are
allowed, as on the media and the installed systems it carries, Google
Chrome comes too (`programs.aizome.chanoma.browser`, 458 MiB more), with
the two unfree cores. Ordinary desktop launches use the catalog's keyring
wrapper. Chanoma starts the underlying browser with its own profile.
The media already carried Chrome in the offline
application cache, behind the catalog's keyring wrapper
(`installer/genkan/rust/src/keyring.nix`). That one comes from the
applications' Nixpkgs and Chanoma's from the system's, which are
pinned apart: at one revision, as they mostly are, the media carry one
Chrome, and when the two give different Chromes (7 and 8 November 2026:
156 and 157) they carry both. No cache has Chrome, so such a system
fetches it from Google when an update changes it. The systems `push-cache`
publishes allow only unfree packages anyone may redistribute
(`redistributable` in `nix/reference-systems.nix`): they have the two
cores, which cache.nixos.org doesn't build, and not Chrome. BlueZ is set to connect quickly and to let
a device that forgot the computer pair again without anyone confirming,
for Chanoma's controllers; BlueZ has one policy for every device, so
this holds for all of them on every Aizome system. That is decided on
purpose, with its cost known, and is not to be removed as a fix
(`desktop/aizome/docs/chanoma.md`, "Decided on purpose").
`nix build .#checks.x86_64-linux.aizome-chanoma-defaults` holds Aizome's
module alone (with unfree packages allowed and refused), the live media
and the installed Aizome system the media carries to all of this, to
the published system having both unfree cores and no Chrome,
and to nothing being started (`autostart`). It is a configuration check: it
runs nothing of Chanoma. The television's own account is the one thing
a grown-up turns on, in Settings. It reads controllers from
evdev itself so that it can grab them, drives libretro cores in its own
process (unpacking zipped games for them), and opens streaming services
in Chrome or Chromium driven through the compositor's IPC. The PIN keeps
out kids with a controller, not someone with a terminal. A forgotten PIN
is reset with the account's password through PAM, from `aizome-sys`'s
`pam` feature (the lock screen's, moved there to share it); box art
comes from thumbnails.libretro.com over HTTPS (`ureq`, as Tenki fetches
the weather). It reads its folders, for games and videos alike, through
`aizome-index` (`desktop/aizome/crates/aizome-index`), a files index in
one SQLite database under `$XDG_CACHE_HOME/aizome/index` that any Aizome
app can share: a second look lists only folders whose modified time
changed. Its design and measurements are in [the files index's
notes](desktop/aizome/docs/files-index.md).

Nintendo 64 support uses the default `libretro.mupen64plus` package
(Mupen64Plus-Next), GLideN64 through Chanoma's OpenGL host, and the pinned
Nintendo 64 game database. See [the Nintendo 64 notes](desktop/aizome/docs/chanoma.md#nintendo-64)
for formats, controls, limits and the optional real-core rendering/resume
check. Search keeps the category it was opened in. Newly found films and
shows wait for approval by default, as games do; saved policies remain in
effect. Switching films back to approval does not approve the existing
library, and playback rechecks the film or show's permission.

What a controller needs is shared with the login screen as two crates:
`aizome-gamepad` (controllers from evdev, by position, through SDL's
database) and `aizome-sofa` (the sofa-sized look, the on-screen keyboard
and the PIN pad, whose ten digits a controller short of buttons presses as
chords with Select). The TV account (Settings, Users & Groups;
`aizome_sys::tv`) is a real account with nologin for a shell, made and
changed by `aizome-tv-account`, a root helper Settings runs through
pkexec under its own polkit action (installed in the package's `libexec`,
as Nisshi's is); its record, nothing secret, is
`/var/lib/aizome/tv-account.toml`. The login screen forces its session,
`aizome-chanoma-session` (the compositor's new `--kiosk` mode with
`aizome-chanoma --tv` alone, ending with it), and `aizome-session` hands
over to it too.

```sh
cargo test -p aizome-index
cargo test -p aizome-gamepad -p aizome-sofa
cargo test -p aizome-chanoma
cargo test -p aizome-greeter                 # the controller at the login screen, the TV account
cargo test -p aizome-settei --test window    # setting the TV account up
CHANOMA_TEST_CORES=<folder of *_libretro.so> \
  cargo test -p aizome-chanoma --test cores -- --ignored --nocapture
nix build .#aizome-checks.chanoma -L
nix build .#aizome-checks.tv -L              # login screen to Chanoma and back, a controller alone
```

The first (also run in the package's check phase) covers the rules,
controller mappings, the frontend and whole evenings through a core the
test defines. The second loads nixpkgs' cores and plays a generated Game
Boy game with gambatte, SameBoy and mGBA. The VM check drives the packaged
app in an Aizome session with a uinput controller alone: found and held,
a game opened, played (its picture read from the compositor), paused and
kept; a page in Chromium clicked, keyed and pointed at, and the overlay
menu over it. The TV check drives the login screen with the same kind of
controller: Alice's password on the on-screen keyboard, the TV account
made by its helper and its PIN pressed on the PIN pad, Chanoma set up and
left in its kiosk session, and the login screen back. None of these is a physical controller, a DRM service or a
television; [Chanoma's notes](desktop/aizome/docs/chanoma.md) record what
has and hasn't been checked.

The lock screen follows enabled Wayland outputs throughout lock acquisition
and the confirmed lock. Every display has a focused password field sharing
one authentication state; mirrors show their source's prompt and explicitly
disabled displays stay off. Output removal destroys obsolete lock surfaces,
returning outputs get new ones, and mode/scale/rotation changes reconfigure
existing ones. The compositor also retargets the keyboard when displays
change or the pointer moves between prompts. It keeps the session locked
while outputs are absent. The
[lock-screen display-change incident](docs/incidents/2026-10-27-lock-screen-display-change.md)
records the failure that led to this.

```sh
nix develop .#aizome -c cargo test --locked --manifest-path desktop/aizome/Cargo.toml -p aizome-shell -p aizome-kit
nix develop .#aizome -c cargo build --locked --manifest-path desktop/aizome/Cargo.toml -p aizome-shell
nix develop .#aizome -c env AIZOME_LOCK_TEST_SHELL="$PWD/desktop/aizome/target/debug/aizome-shell" \
  cargo test --locked --manifest-path desktop/aizome/Cargo.toml -p aizome-comp --test lock_displays -- --include-ignored
```

The shell tests cover authentication, every display's field, output loss
during lock acquisition, no-output intervals, surface replacement and view
updates. `lock_displays` uses a test lock client to check that lock surfaces
refit mode/scale/rotation changes and that the keyboard follows the pointer
between displays' lock surfaces. Its desktop cases, ignored unless explicitly
run with the built shell, use the real shell and compositor over private
Wayland sockets to check repeated output removal/restoration, disabled
outputs, lid-close/undock/lid-open, DPMS, mirrors, input isolation and which
prompt has the keyboard. `aizomectl input-state` names the lock surface with
the keyboard (`the lock screen on <output>`). These are component checks,
not physical suspend/resume or ISO qualification.

Aizome's portal backend, `crates/aizome-portal`, answers
`org.freedesktop.impl.portal.FileChooser` in Aizome sessions
(`session/aizome-portals.conf`); D-Bus starts it as
`aizome-portal.service`, and the module adds the package to
`xdg.portal.extraPortals` so its activation file and `aizome.portal` are
found. Each request runs a chooser process built from Hako's library
(model, sidebar rows, path bar, icons), which the frontend's
`Request.Close` ends. It opens over the asking app's window through
xdg-foreign v2: Sukumo's `WindowOptions::foreign_parent`, which the
kit takes as `WindowSpec::foreign_parent`. The behaviour and its limits are in
[Aizome's apps](desktop/aizome/docs/apps.md#the-file-chooser-portal).

```sh
nix develop .#aizome -c cargo test --locked --manifest-path desktop/aizome/Cargo.toml -p aizome-portal
nix develop .#aizome -c cargo build --locked --manifest-path desktop/aizome/Cargo.toml -p aizome-portal
nix develop .#aizome -c env AIZOME_PORTAL_TEST_BIN="$PWD/desktop/aizome/target/debug/aizome-portal" \
  cargo test --locked --manifest-path desktop/aizome/Cargo.toml -p aizome-comp --test portal -- --include-ignored
```

The first covers the bus (a private D-Bus with a stand-in chooser), the
chooser in each mode on the kit's stand-in platform, and its goldens. The
last runs the real chooser under a headless compositor over a test window
that exported itself, and checks that it is that window's dialog and takes
the keys. Neither runs a browser or the installed session.

Hako's `--file-manager-service` answers `org.freedesktop.FileManager1`
at `/org/freedesktop/FileManager1`. Chrome's Show in Folder, including the
OpenURI portal's `OpenDirectory` route, reaches `ShowItems`; Hako opens one
window for each parent folder, with that folder's items selected.
`ShowFolders` opens each folder itself. One call opens at most 16 windows.
Only local file URIs are supported; `ShowItemProperties` returns
NotSupported.

The service hands requests, with the caller's activation token, straight to
a running Hako's instance socket. With no Hako running, it starts the
`aizome-hako` on `PATH` through aizome-sys, as the Dock does: in an app scope
of its own, so the window outlives the service and runs with apps' weight,
and with only the caller's token. A Hako handing its requests to a running
one forwards its token too. Concurrent launches take turns on a lock beside
the socket, so only one becomes the instance.

The service starts with `aizome-session.target`, before desktop autostart,
and stops on logout. It has no global D-Bus activation file, so installing
Aizome does not replace another desktop's provider. A later file manager
cannot displace it during Aizome; a pre-existing owner that refuses
replacement causes a logged startup failure rather than a queued service.

```sh
nix develop .#aizome -c cargo test --locked --manifest-path desktop/aizome/Cargo.toml -p aizome-hako --lib --test file_manager --test files
nix build .#aizome-checks.session-launcher-systemd --no-update-lock-file
```

The package check phase includes Hako's unit and file-manager bus tests,
with `dbus-daemon` on a private bus of their own configuration (a build
sandbox has no `/etc/dbus-1`). They run the real executable, which hands
requests to an isolated instance socket, including escaped filenames,
tokens, folder selection, the window limit, invalid URIs and name ownership.
With no instance, a stand-in `aizome-hako` on `PATH` records the arguments
and token it was started with. The unit tests include concurrent launches
of the instance. The UI tests check that reveal requests select the files,
one window to a folder, and that the last window takes the token. These are
component checks, not browser or ISO qualification.

### Utsushi diagnostics

Utsushi sends FFmpeg's nonfatal library diagnostics to the
`aizome_media::ffmpeg` log target at debug level; verbose decoder traces
use trace level. For seek investigation, run
`RUST_LOG=aizome_media::ffmpeg=debug aizome-utsushi FILE`. Fatal FFmpeg
messages stay at error level, and failed open/decode operations still
report errors through the player's normal UI. This changes diagnostic
routing, not open-GOP recovery or frame selection. The media crate's
`diagnostics` integration test exercises the C variadic bridge concurrently
and seeks/rate changes in a generated open-GOP H.264 fixture, including
post-seek snapshots. It does not certify every recovery frame's fidelity.

### Sukumo

Sukumo, Aizome's toolkit, is in `desktop/aizome/sukumo`: the Wayland engine
and native Rust toolkit from Sidestep's `aizome` branch, without Sidestep's
Objective-C runtime and frameworks ([its README](desktop/aizome/sukumo/README.md),
[migration record](docs/migration.md#sukumo)). Its crates keep their names,
`sidestep-engine` and `sidestep-ui`, and so do its `SIDESTEP_*` environment
variables. It is a Cargo workspace of its own, as Sidestep's was. Aizome's
workspace excludes it and takes the crates by path, from inside its own
directory so Cargo hashes them relative to the workspace, which the
compositor's ABI fingerprint relies on ([reload](desktop/aizome/docs/reload.md)).
A change to Sukumo is a change to the compositor's core: it can't reload,
and runs at the next login.

Sukumo's lock is the subset of Aizome's its crates use. When Aizome's lock
moves one of their dependencies, prune a copy of it to make Sukumo's again
(the README has the command). Aizome's and Genkan's packages copy
`sukumo/Cargo.toml` and `sukumo/crates` with the kit. Its own tests run with:

```sh
nix develop .#aizome -c cargo test --locked --manifest-path desktop/aizome/sukumo/Cargo.toml
nix build .#checks.x86_64-linux.sukumo -L
```

The check also runs the toolkit's Wayland tests under a headless sway, and
fails if they skip. It replaces the Linux and Wayland jobs of Sidestep's CI
for this code. The frame and image budgets only measure, and run by hand
under `desktop/aizome/sukumo/scripts/headless-wayland`.

Sidestep stays a separate product for objc2 programs. It is not kept in
step with Sukumo. To bring a Sidestep change across, apply it with
`git apply --directory=desktop/aizome/sukumo`; the crates' paths are the
same.

Nisshi (`desktop/aizome/apps/nisshi`), Aizome's log viewer, reads the
journal and /var/log through `aizome-nisshi-helper`, a second binary of the
same crate that uses only the library's `query` and `protocol` modules.
The window runs it as the user. **Unlock** runs another copy through
`/run/wrappers/bin/pkexec --disable-internal-agent` under
`org.aizome.Nisshi.read-system-logs`, whose policy the package writes to
`share/polkit-1/actions` naming `$out/libexec/aizome-nisshi-helper`, the
path the window finds beside itself. Keep that boundary: the window sends
data, never arguments. The helper checks each query and builds journalctl's
arguments itself from options that only read. It reads files only under
/var/log, honours `NISSHI_JOURNALCTL` and `NISSHI_LOG_DIR` only when it
isn't root, and ends when its input closes. The Aizome module turns on
NixOS's pkexec wrapper (`security.polkit.enablePkexecWrapper`, where the
option exists).

```sh
nix develop .#aizome -c cargo test --locked --manifest-path desktop/aizome/Cargo.toml -p aizome-nisshi
nix develop .#aizome -c cargo test --release --manifest-path desktop/aizome/Cargo.toml -p aizome-nisshi --test perf -- --nocapture
nix build .#aizome-checks.nisshi -L
```

The first runs the real helper over a stand-in journalctl and pkexec
(`tests/reader.rs`), besides the headless window and its pictures. The
last boots a disposable VM to check the installed policy, the setuid
wrapper and the helper as root through real polkit. Neither types a
password into a desktop's dialog.

Whole-boot search pages through older journal entries and uses the same
matcher as the visible messages, including friendly source names and text
with terminal styling removed. Raw `FIELD=value` terms are sent to the
helper as journal matches. Opening a second instance replaces the current
query and passes its `XDG_ACTIVATION_TOKEN` to the existing window; it does
not request a fresh token from that background window's old input.


## AirPlay screen mirroring

`nix run .#airplay` opens Sekka's AirPlay window (Kagami,
`desktop/aizome/apps/kagami`), built independently through Aizome's narrow
workspace source and dependency cache. It uses the local kit and keeps all
network, Bluetooth and process work off the UI thread. The window currently
requires Wayland. `nix run .#doubletake` exposes the sender's CLI, including
its X11 capture support, for diagnostics.

`nix/doubletake.nix` pins the upstream sender and Go dependencies, includes
the GStreamer H.264 encoders and PipeWire/PulseAudio capture plugins, and
builds with FDK AAC-ELD as well as the built-in ALAC encoder. The UI selects
30 fps H.264 with automatic bitrate and encoder fallback. It uses the
sender's private Unix-socket API, not CLI output parsing. PINs/passwords
travel through that socket, never command arguments or environment variables.
The small daemon patch waits for shutdown on the main goroutine so exiting
does not race capture cleanup.

Each window owns a private mode-0700 directory under `XDG_RUNTIME_DIR`, a
sender process group, and temporary pairing keys. Closing sends disconnect,
stops and reaps the process group, and removes the directory. A parent-death
signal stops the sender if the UI crashes; a forced UI kill may leave keys
in its private runtime directory until logout. No login service starts
discovery or sharing. There is no automatic receiver selection or reconnect.

Bonjour discovery comes from the sender. A separate BlueZ worker listens for
Apple's AirPlay target advertisements and reads `/info` only from advertised
private/link-local IPv4 endpoints to recover their names. It bounds response
sizes, connection time and probe count, never pairs Bluetooth devices, and
releases its own discovery session on exit. A zero-address advertisement
requires another discovery/transport route. Use Direct Wi-Fi attempts AWDL
on adapters supported by the pinned radio backend. Manual IPv4 and port entry
is also available.

Discovery Details preserves each AirPlay Bluetooth beacon, including zero
addresses, malformed advertisements and failed `/info` requests. It displays
Bluetooth address/type, RSSI, TX power when supplied, local name/alias,
decoded flags/seed/address/port, raw Apple manufacturer bytes, probe errors,
and the full successful `/info` plist. Duplicate IP advertisements remain
separate records. BlueZ properties are explicitly labelled as cached; polling
them is not evidence of a fresh radio observation. Bonjour records are shown
separately. Copy All Results exports those records as JSON, without pairing
credentials. `--discovery-details` opens the details window at launch;
`--discover-bluetooth` prints diagnostic JSON snapshots for 20 seconds.

Discovery can sort RSSI descending, unknown values last, with stable identity
tie-breaks, or use stable Bluetooth address order. The choice survives scan
updates. Track shows only the selected BlueZ object, pins the signal header
outside the scrolling metadata, retains the last result if the object vanishes,
and never guesses across private-address rotation. A bounded history records
up to 120 samples from new BlueZ reports, not repeated cached polls. A separate
PropertiesChanged listener with DuplicateData enabled supplies report counts,
RSSI and timestamps; its connection is closed and thread joined on shutdown.
Old reports are marked stale. Copy Tracking Results includes the history.

The probe reports the failing stage (TCP connect, request, headers or body).
Continuity type 0x16 is preserved as a peer-to-peer advertisement, not decoded
as an IP. Bluetooth discovery does not establish AWDL. In particular, an
unreachable advertised LAN address cannot be fixed by changing PIN/SRP or
HTTP headers: no AirPlay exchange has occurred yet. Apple's peer-to-peer route
requires a separate Wi-Fi link followed by scoped IPv6 service discovery and
session setup. The pinned sender excludes link-local-only discovery interfaces
and drops IPv6 scope. Kagami therefore browses `_airplay._tcp` through Avahi on
the specific AWDL interface, resolves IPv6, and sends `fe80::…%awdl0` to the
sender. The scope is used locally on TCP/UDP sockets. A short-lived BlueZ
AirPlay-source advertisement accompanies direct discovery. Raw radio reports
and capability checks are included in Discovery Details and its JSON export.
Radio counters distinguish locally reflected AWDL frames from remote action
headers, invalid radiotap headers and general 802.11 traffic. Packet contents
are not retained. Counters describe received headers, not a completed session.

`services/airplay-radio` is a separate Cargo workspace. It pins Owly's Rust
radio/AWDL libraries, revision `6f2e8ea99aed0687558d78a1dd49154ab3a5fa76`,
instead of the old unmaintained C OWL implementation. The helper handles only
the radio; all AirPlay discovery, pairing, screen capture and media stay in
the unprivileged app. `nix/airplay-peer-session.nix` starts a fixed transient
system unit through pkexec, with a bounded lifetime and `ExecStopPost`
recovery. The UI closes its control pipe to release the radio. Owly journals
network changes; teardown and crash recovery restore the previous station
connection. Temporary NetworkManager/udev configuration and the narrow
IPv6 UDP firewall rule for `awdl0` are removed afterward. No service starts
at boot and no host NixOS rebuild is needed to try a packaged session.
The module writes `/etc/sekka/airplay/open-firewall`; the temporary helper
honours `false`, including when launched through a standalone package.

Intel currently uses an exclusive channel-6 link: normal Wi-Fi and Internet
access pause for the session. AirDrop's proximity cutoff is disabled so it
does not hide a reachable TV. `--discover-peer` performs a 60-second hardware
trial; `--discover-peer-149` tests channel 149 explicitly. The kernel still
enforces regulatory restrictions. `--diagnose-peer-airdrop` adds the anonymous
AirDrop v3 wake-up advertisement for an unlocked iPhone in Everyone mode. It
uses connectable advertising at 100 ms, as required by Owly's BLE-5; it does
not offer files or connect to AirDrop services. Normal TV discovery does not
send this diagnostic advertisement. A radio coming up is not proof of a peer
connection or successful AirPlay. These paths remain experimental until a
physical receiver completes pairing and sustained screen/audio playback.
The privileged session wrapper also accepts `observe SECONDS` (at most 60):
it listens on channels 6, 44 and 149 without injecting AWDL frames, using the
same recovery journal and timeout. This distinguishes channels on which peers
are heard from channels on which an active connection can be established.

Physical checks on 2026-11-10 used Intel BE211 `8086:e440`, Linux 7.3.3,
`iwlmld`, firmware `107.1b444747.0`. Channel-6 sessions started and restored
the previous Wi-Fi connection automatically. Keeping the temporary IBSS
interface suppressed remote AWDL reception on this driver. A receive-only
monitor heard remote AWDL on channels 6 and 149; removing the IBSS before
starting the AWDL engine on channel 6 enabled IPv6 Bonjour discovery of
AppleTV14,1 receivers. The selected physical TV completed PIN pairing,
pair verification on reconnect, and stream setup, but video keyframe TCP
writes timed out before sustained playback. Both failures preceded the
two-minute diagnostic timeout. Passive monitor operation does not provide
the hardware acknowledgements that the IBSS strategy was intended to supply.

`--monitor-mode --peer-trial` opens a two-minute monitor-only GUI trial;
`--monitor-149 --peer-trial` selects channel 149. For 5 GHz the helper first
does an ordinary passive AP scan to learn regulatory information, then checks
the kernel's transmit permission. It never clears regulatory restrictions.
That scan made channel 149 available on the tested laptop, but the unpatched
Intel firmware asserted when AWDL transmission began and reloaded the radio.

`nix build .#airplay-intel-driver` builds an opt-in `iwlmld` module against
the root flake's latest kernel, with the
[proposed upstream legacy injection correction](https://lkml.iu.edu/2610.1/04784.html).
The original driver treats the 5-GHz index for 12 Mbps as 5.5 Mbps CCK.
The backport translates band-relative indices and preserves the negative
fallback sentinel. Its check compiles the actual driver rate functions,
exercising all legacy rates, the fallback and HT MCS7. It does not certify
radio transmission. No channel or power-limit policy changes are included.

`.#airplay-intel-trial` packages a bounded, opt-in helper for the tested
`wlp0s20f3` laptop. It requires an exact kernel-version match, temporarily
loads the module, and restores the booted system's driver and saved Wi-Fi
connection in the service's cleanup path. Trials are limited to 120 seconds.
The normal app package does not load or install this experimental module.
An initial loader attempt incorrectly removed the dependent modules too;
the corrected launcher removes only `iwlmld`. Physical validation of the
corrected 5-GHz path showed that rate translation alone is insufficient:
the traced module reported channel 149 (5745 MHz), survived three seconds
without AWDL TX, then sent firmware rate `0x4102` (12 Mbps OFDM, antenna A)
and immediately hit firmware assertion `0x13266`. Automatic recovery restored
the original module and guest connection. The diagnostic build reports its
module version and rate-limited TX metadata, without packet contents.
The monitor trial requests HT MCS7 for data only when the peer advertises
support; action/multicast traffic retains the basic rate. The physical HT
trial still timed out writing its first video keyframe: TCP acknowledged
about 23 KB, left about 118 KB queued and retransmitted repeatedly. The radio
remained up. An opt-in IBSS receive-filter patch admitted remote AWDL peers,
but firmware asserted `0xB70` after roughly one minute. It is disabled by
default and available only as an explicitly selected battery experiment.

The pinned AWDL library is patched to schedule fixed-channel unicast against
the destination's advertised clock and to apply guards at its slot boundaries.
Three regressions fail with shared-clock scheduling and pass with the patch;
the existing fixed-radio test now measures the destination's announced slots.
The physical retry still failed at the first keyframe. Its trace showed the
TV retaining channel-6 slots and peer clocks within a few milliseconds of the
elected clock; clock correction is not evidence of a fix for this receiver.
Sustained physical media remains unverified.

The UI batches each complete JSON request and newline into one socket write.
The sender decodes the JSON object without waiting for the newline and closes
after replying; separate writes raced that close and could produce `EPIPE`
after a successful command. A regression fixture answers on JSON completion.
Read-only polling tolerates bounded transient failures without killing the
sender; commands with a lost reply are reconciled by status, never replayed.
A stopped sender offers Restart AirPlay and clears stale LAN discovery.
References: [Apple's discovery documentation](https://support.apple.com/en-gb/guide/deployment/-dep9151c4ace/web),
[Bluetooth beacon layout](https://github.com/FDH2/UxPlay/wiki/Bluetooth_LE_beacon),
and [Owly's hardware support](https://github.com/t4t5/owly#supported-hardware).

`nixosModules.airplay` provides `programs.sekka-airplay.enable`, `package`
and `openFirewall`. Sekka's live and installed desktop modules enable it by
default. The module permits UDP 5353 for discovery and 60000–60002 for the
sender's timing/audio traffic, matching its fixed port range. It adds no TCP
listener. `openFirewall = false` leaves firewall policy to the administrator;
existing systems need the module activated before receiver-initiated timing
works through a default-deny firewall. One simultaneous share is supported
by the window's port range.

```sh
nix build .#airplay .#doubletake --no-update-lock-file
nix build .#checks.x86_64-linux.airplay-media .#checks.x86_64-linux.airplay-packages --no-update-lock-file
nix build .#checks.x86_64-linux.airplay-radio --no-update-lock-file
cargo test --locked --manifest-path desktop/aizome/Cargo.toml -p aizome-kagami
```

### AirPlay research and evidence priorities

The [investigation handoff](docs/airplay-investigation.md) records the physical
evidence, source limits, stopped test window and next autonomous comparison.

The follow-up four-case physical batch on November 10 reached PIN pairing in
two cases, then timed out reading the encrypted post-control `/info` response.
TCP smoothed round-trip times reached roughly 4–5 seconds. The other two cases
did not discover the selected TV and therefore did not test media throughput.
There was no firmware assertion and Wi-Fi recovery completed in all four.
Do not describe those cases as codec failures or a repeat of the earlier IDR
timeout: this batch failed before media setup completed.

The following primary sources inform subsequent experiments:

| Source | Scope and consequence |
| --- | --- |
| [Apple deployment guidance](https://support.apple.com/en-gb/guide/deployment/-dep9151c4ace/web) | Documents Bluetooth-assisted discovery followed by peer Wi-Fi, channel sharing and supported social channels. Discovery over Bluetooth does not establish a usable media path; channel 149 is not the only possible path. |
| [Apple MFi program](https://mfi.apple.com/en/how-it-works), [LG hospitality requirements](https://www.lg.com/us/business/airplay-for-hospitality) | Manufacturer specifications and certification are licensed resources; the public MFi technology list explicitly includes AirPlay audio. These pages do not supply a public modern mirroring wire specification. LG's hospitality integration is not evidence that a discovered AppleTV14,1 uses LG's QR workflow. |
| [OpenAirPlay specification](https://openairplay.github.io/airplay-spec/) | Its stated baseline is Apple TV software 5.0/iOS 5.1/iTunes 10.6. Useful framing history, but insufficient authority for modern HAP/PTP behavior. |
| [PyATV HAP authentication](https://github.com/postlund/pyatv/blob/master/pyatv/protocols/airplay/auth/hap.py), [record framing](https://github.com/postlund/pyatv/blob/master/pyatv/auth/hap_session.py) | Independent implementation of PIN setup, pair verification and 1024-byte encrypted records with a little-endian length used as authenticated data. Compared with the pinned sender; no specific mismatch explaining this timeout was identified. This is source comparison, not independent physical qualification. |
| [UxPlay](https://github.com/FDH2/UxPlay), [its cryptography notes](https://github.com/FDH2/UxPlay/wiki/crypto) | A useful independent receiver for legacy pairing/FairPlay. Its supported protocol generation must be considered before treating a passing local test as evidence for a current Apple TV's HAP session. |
| [OWL requirements](https://github.com/seemoo-lab/owl#requirements), [Owly radio modes](https://github.com/t4t5/owly#modes) | Hardware ACK of received unicast matters independently of injection. Passive monitors can receive discovery yet cause repeated peer retransmissions. Owly uses an associated station, IBSS/AP or active monitor to provide ACKs. |
| [Owly Intel investigation #4](https://github.com/t4t5/owly/issues/4) | Reports an AX211 peer repeating one frame seven times without ACK, plus firmware failures with receive-filter modifications. Relevant hypothesis for BE211, not proof that all Intel generations behave identically. |
| [Owly PR #102](https://github.com/t4t5/owly/pull/102) | Proposes QoS No Ack in the actual data header because newer Intel TX paths omit radiotap's no-ACK request. The local 7.3.3 `iwl_mld_fill_tx_cmd` likewise does not propagate `IEEE80211_TX_CTL_NO_ACK`. The pinned PR-head backport is isolated in `qos-noack`; it is not a default or a proven BE211 fix. |
| [Owly PR #21](https://github.com/t4t5/owly/pull/21) | Reports a P2P GO context carrying AWDL alongside normal Wi-Fi on one AX211 configuration. The opt-in `p2p-go` trial uses a channel-6 GO and monitor with the same local MAC, checks permitted channel/concurrency, refuses existing interfaces and uses the recovery journal. No DHCP, routing or authentication service runs on the GO. Defaults retain the existing radio mode. This is not qualification of BE211. |

The November 11 autonomous comparison held channel, rate, sender and synthetic
source constant and changed only QoS No Ack. Baseline selected the intended TV
and failed in the transient-pairing/reconnect path before a PIN or stream.
Of 218 observed incoming data frames from that TV addressed to the laptop,
181 had the retry flag; the strongest recent signal was approximately -38 dBm.
The longest consecutive repetition run was 19 frames. QoS No Ack did not
discover the TV over Bonjour, although the same AWDL peer remained audible.
Both cases restored Wi-Fi without a firmware assertion. This supports the
missing receive-ACK hypothesis; it is not a measured packet-loss rate or
proof that the QoS change caused discovery failure.

The radio reports counts of incoming AWDL data
addressed to its own MAC, retry flags and consecutive repeated sequence
numbers, grouped by transmitting peer. It retains no packet payloads. These
are observations from the local monitor, not proof of over-the-air TX or an
independent ACK capture. Correlate them with TCP received/ACKed bytes, RTT and
session stages before changing authentication, encoding or timeouts. Repeated
incoming frames would support investigating hardware receive ACKs; stalled
outgoing data with the receiver absent supports TX queue/retry investigation.
Neither is established merely by the app entering its streaming state.

### Prepared hardware test battery

`nix build .#airplay-test-battery --out-link .work/airplay/test-battery`
prepares the app, pinned radio and sender variants, and the optional Intel
modules before a hospital testing window. Nothing is installed in the booted
system, and building or listing the plan does not start discovery, capture,
Bluetooth advertising or a radio session. The output link keeps the complete
closure available without an Internet connection during testing.

The [case catalog](tests/airplay-battery-cases.json) has 34 prepared cases:

| Suite | Cases | Maximum radio time, excluding setup/recovery | Purpose |
| --- | ---: | ---: | --- |
| `quick` | 3 | 3 minutes | Current baseline, legacy 12 Mbps and MTU 1280 |
| `radio` | 16 | 16 minutes | P2P GO receive-ACK context, rate/modulation, TX ACK request, QoS No Ack, A-MSDU, RSSI cutoff, neighbour echoes, MTU, clock comparison and 1/2 ms injection pacing |
| `media` | 11 | 55 minutes | Synthetic/desktop capture, bitrate/FPS, audio, VAAPI/software, HEVC, playout lead, keyframe-write grace and socket buffering |
| `driver` | 7 | 7.5 minutes | Receive-only channels, stock/corrected rate mapping, power saving, IBSS filtering and regulated 44/149 transmission |
| `all` | 34 | 78.5 minutes | All cases once; quick cases already belong to radio |

Media cases have five-minute leases to allow PIN entry, screen selection and
at least 60 seconds of observation. Close the app to finish a case early.
Synthetic cases generate video/audio and do not capture the desktop. The
two-minute limit still applies to cases that reload the Intel module; they
measure radio behavior without requiring a TV handshake. Driver cases are
specific to the tested `wlp0s20f3` laptop and require its kernel version to
match the built module. The receive-only case does not reload a driver.

Run the battery as the desktop user from an interactive terminal:

```sh
.work/airplay/test-battery/bin/sekka-airplay-battery plan --suite all
.work/airplay/test-battery/bin/sekka-airplay-battery run --suite quick --target 'EXACT TV NAME'
.work/airplay/test-battery/bin/sekka-airplay-battery run --suite radio --target 'EXACT TV NAME'
.work/airplay/test-battery/bin/sekka-airplay-battery run --suite media --target 'EXACT TV NAME'
```

For autonomous operation, use `--autonomous --target 'EXACT TV NAME'
--device-id 'AA:BB:CC:DD:EE:FF' --case baseline-mcs7 --case qos-noack`.
This mode also works without a terminal. It starts the direct radio, selects
one uniquely named receiver only when its expected device ID and scoped AWDL
endpoint match, then starts synthetic video. The default is `synthetic-low`;
`--media-profile synthetic-video` or `synthetic-av` selects the other synthetic
sources. Desktop capture is rejected in this mode. Linux may request one
administrator authentication per batch; any TV PIN is entered in the app and
never placed in arguments, environment variables or logs.

Each autonomous case attempts one connection and stops on a sender error,
90 seconds without target selection, 180 seconds without stream setup after
selection, or 75 seconds of reported streaming. The existing radio lease is
the outer bound. The runner advances and saves results without asking for a
terminal verdict. No password/PIN guessing or unbounded reconnect loop occurs.
All automatic TV verdicts remain `unverified`: sustained sender state and TCP
delivery do not prove what the physical display rendered. An observer or an
independent view of the TV is still needed to certify picture and sound.

Use the room name visible on the TV, not a Bluetooth identifier. Without
`--autonomous`, the runner never chooses a receiver. In each manual media window click Use Direct
Wi-Fi, choose that TV, enter its PIN in the app and choose a screen when asked.
The app rejects a different TV during a battery run. Automated discovery cases
only probe a uniquely named receiver on `fe80::…%awdl0`; ambiguous or missing
names cause no probe. Three small `/info` requests and ICMP at two sizes
measure reachability without pairing. A TV may ignore ICMP, so loss there
alone does not establish an unusable AirPlay connection.

Small probes cannot validate video throughput. Add `--mirror` to any radio
trial to test its exact settings with the normal sender and a five-minute
lease (two minutes for module reloads). Add `--media-profile synthetic-low`
to use a low-rate synthetic source with those same radio settings. All nine
media profiles are selectable; `--help` lists them. Receive-only cases cannot
mirror. Media trials omit the extra probes to avoid interfering with the
handshake or video measurement.

The earlier dropout comparison used baseline, injection pacing and packet
size with actual video. Retained here for reproduction:

```sh
.work/airplay/test-battery/bin/sekka-airplay-battery run --target 'EXACT TV NAME' --mirror \
  --case baseline-mcs7 --case pacing-1ms --case pacing-2ms --case m6-mtu1280
.work/airplay/test-battery/bin/sekka-airplay-battery run --target 'EXACT TV NAME' --mirror \
  --case pacing-1ms --media-profile synthetic-low
```

The four-case comparison allows up to 20 minutes of radio time, plus setup
and recovery; close each window once its result is clear. `plan` accepts the
same selection, mirroring and profile options and shows the resulting time.

Linux may request one administrator authentication per batch. An immutable, store-owned
broker accepts only catalog IDs and starts the existing bounded system-unit
helpers. The GUI communicates through a same-user Unix socket; it never runs
as root. Each case releases its control pipe and waits for helper cleanup
before the next case. The runner checks that the previous Wi-Fi connection
returned and temporary AWDL interfaces disappeared, and aborts if recovery
cannot be verified. Ctrl-C closes the lease; systemd also bounds the service
and owns recovery after an app/runner crash. No regulatory restrictions or
transmit-power limits are bypassed. Driver cases restore the booted module
and its original power setting.

Select individual cases or run an A/B/A comparison without rebuilding:

```sh
.work/airplay/test-battery/bin/sekka-airplay-battery run --target 'EXACT TV NAME' \
  --case baseline-mcs7 --case pacing-1ms --case baseline-mcs7
.work/airplay/test-battery/bin/sekka-airplay-battery run --target 'EXACT TV NAME' \
  --case synthetic-low --case screen-auto
.work/airplay/test-battery/bin/sekka-airplay-battery run --target 'EXACT TV NAME' \
  --case driver-149
```

`--repeat 2` or `3` repeats the selected sequence. Prefer targeted repetitions
over spending the window repeating known firmware crashes. An all-suite run
is deliberately explicit; it includes experiments already known to fail.
The broker has a four-hour overall bound and accepts at most 100 case starts.

Each run creates a private `airplay-results-TIMESTAMP` directory, or a new
directory specified with `--output`. `plan.json` records the exact store
paths, kernel, selected cases and target. Each case saves its settings, JSONL
radio/app events, TCP samples and summary, target probe timing, kernel log,
network restoration state and result. `summary.json` and `summary.tsv`
distinguish discovery, PIN, pairing, stream setup, keyframe timeout, firmware
reset and the human TV verdict. Interrupted runs retain completed results and
the partial case's events; their summary marks incomplete evidence and never
assumes recovery succeeded. Rebuild a summary without hardware access with:

```sh
.work/airplay/test-battery/bin/sekka-airplay-battery report --output /path/to/airplay-results
```

PINs, pairing files, screenshots and packet/application payloads are not
collected. The app keeps pairing keys only in its private session and erases
them on normal case shutdown. A forced kill can leave its private runtime
directory until logout, as with normal app use. Result metadata includes TV
names, network addresses and adapter details; inspect it before sharing.

Interpret results in this order:

1. Confirm discovery, `/info` latency and radio stability. Compare packet sizes,
   pacing and rates while holding laptop/TV position constant. Use TCP ACKed
   bytes, retransmissions and queued bytes to separate delivery from buffering.
2. Try low-rate synthetic video without audio, then normal-rate synthetic video,
   synthetic audio, and desktop capture. This separates the radio path from
   capture, encoding and audio setup. Low-rate success is diagnostic, not the
   requested high-quality outcome.
3. If only startup fails, compare the eight-second keyframe-write deadline and
   256 KiB send buffer separately. Growing queues or latency count as failure
   even if the app stays in its streaming state. The normal sender is unchanged.
4. Run driver experiments separately. A 149 assertion with valid OFDM encoding
   calls for driver/firmware TX-queue analysis, not another country override.
   The IBSS filter admits discovery but has not provided a stable data path.
5. A promising case must show actual moving video and expected audio for at
   least 60 seconds, then repeat with normal 30-fps capture, five minutes of
   playback, mute/unmute, stop and reconnect. Stream setup alone is never a pass.

Further experiments are gated on this evidence, not claimed as implemented:
confirm hardware RX ACKs with an independent capture adapter; isolate firmware
queue/TID/LMAC handling before another 149 driver patch; test an independently
supported USB adapter; and compare a normal LAN path when the network permits
it. Accepting Block Ack without verified hardware support, forcing election
dominance across nearby rooms, or changing RF limits are not battery cases.
The current exclusive Intel path pauses the laptop's Internet connection;
online video also requires an independent Internet route or a working shared
radio path before it can satisfy the original use case.

Offline validation is `nix build .#checks.x86_64-linux.airplay-battery`.
Its fake helper/Unix-socket fixtures check bounded selection, exact receiver
matching, lease release on EOF, broker rejection, cleanup, evidence reporting
and recovery gating without operating host radios. The radio derivation also
runs the patched AWDL protocol tests; paced variants run their radio-library
unit tests. Sender variants run the sender's Go checks. These checks prepare
the battery; they do not qualify its new cases on a physical television.

The sender build runs its Go protocol and capture tests with AAC-ELD enabled.
`airplay-media` uses the packaged binaries, synthetic screen/audio and
loopback receiver fixtures for PIN pairing, actual received media, mute,
disconnect, reconnect and process cleanup. It never captures the host screen
or connects to a physical TV. `airplay-packages` checks live/installed desktop
selection and the disabled/firewall overrides. Rust tests cover the UI
states, socket framing/bounds, PIN target/port handling and Bluetooth parsing
and `/info`. `AIRPLAY_TEST_SCREENSHOTS=/absolute/directory cargo test …
screenshots` renders fixture UI images; they are not real-TV evidence.

These are component checks. They do not qualify an ISO, a physical TV,
protected browser video, or the hospital network. Before claiming receiver
compatibility, record its model/firmware and test real capture, audible audio,
passcode rejection/retry, cancellation and stopping on that receiver. Keep
release publication inhibited.

## Tatami Bluetooth

`desktop/tatami/bluetooth` is a separate GTK 4/libadwaita Cargo workspace,
packaged as `bluetooth` (`tatami-bluetooth`). The bar, menu and Super+Ctrl+B
launch it through `tatami bluetooth`; its desktop entry also opens the same
single application instance. Its session stylesheet imports `tatami-gtk`
through `config/tatami-bluetooth/style-dark.css`, with the same XDG override
rules as Displays and Network.

The unprivileged window uses GIO's asynchronous D-Bus calls to BlueZ's
[Adapter1](https://bluez.readthedocs.io/en/latest/adapter-api/),
[Device1](https://bluez.readthedocs.io/en/latest/device-api/) and
[Agent1](https://bluez.readthedocs.io/en/latest/agent-api/) APIs. Reads and
ordinary property changes have five-second deadlines; pairing has two minutes
and connecting has thirty seconds. A snapshot is read every three seconds,
with reads serialized and stale action/session results discarded. Rows keep
their widgets across status and battery updates. Each BlueZ session is pinned
to its unique bus owner, which is also checked on incoming agent calls.
The application's KeyboardDisplay agent handles only a pairing explicitly
started here and never replaces the default agent. It rejects unanswered
prompts and closes display-only prompts when pairing finishes. Discovery
belongs to this connection; it never sets global Discoverable or Pairable.
Closing cancels pairing, releases discovery and unregisters the agent. BlueZ's
bus-owner changes clear old state and prepare a new session.

Aizome's Bluetooth pane informed the grouped device lists, device settings
and the pairing dialog lifecycle. No Aizome workspace or dependency is pulled
into Tatami. The root flake uses this local crate with its own narrow source
filter and lockfile.

```sh
nix build .#bluetooth .#tatami --no-update-lock-file
```

The Bluetooth package's checks run the real GTK controls and GIO marshalling
under Xvfb against a simulated BlueZ service on a private `dbus-daemon`.
They cover power and failed changes, multiple adapters, discovery ownership,
connect/disconnect, battery updates, PIN and passkey entry, comparison and
service authorization, display-only prompts, rejection and cancellation,
spoofed agent calls, rename/trust/block, confirmed removal, adapter loss,
service restarts and closing with a pending pairing.
The integration test is ignored by an ordinary `cargo test` because it needs
an isolated display and `dbus-daemon`; the package check explicitly includes it.
`TATAMI_BLUETOOTH_TEST_CAPTURES=/absolute/directory` optionally saves original
GTK captures with simulated devices for review, not hardware evidence.
These are component checks, not ISO builds, VM installations or physical
Bluetooth interoperability validation. Physical adapter/device pairing remains
to be checked; the test fixture does not emulate a Bluetooth controller.

## Activity

Tatami's Activity window (`desktop/tatami/activity`, `tatami-activity`) is a
GTK 4 and libadwaita crate of its own, as Displays and Network are. A sampler
thread (`sampler.rs`) reads `/proc` and `/sys` every interval and sends the
window a plain `Frame`; the window updates its rows (GObjects, `entry.rs`) in
place and re-sorts, so selection, expansion and scrolling survive a reading.
Costly figures are rationed: `smaps_rollup` (PSS, private, shared) every
fifth reading unless the Memory view shows or the process is selected, and
each process's DRM file descriptors every tenth. Rows are grouped into
applications in `apps.rs` from the process tree and systemd units, with
process managers (init, systemd, kthreadd, the compositor) breaking the tree,
and named from Hyprland's clients and launcher entries; the unit tests there
cover Chromium moving itself into a scope and helpers reparented to systemd.

NVIDIA figures come from NVML, opened with `dlopen` (`nvml.rs`), so the crate
has no NVIDIA build dependency; NixOS's library is in `/run/opengl-driver/lib`.
AMD, Intel and other DRM drivers' per-process figures come from
`/proc/PID/fdinfo` (`gpu.rs`, the kernel's drm-usage-stats format), with a
client shared between processes counted once.

The processor's RAPL counters are root-only (CVE-2020-8694). The window stays
unprivileged: `tatami power-meter` (`tool/src/power_meter.rs`) runs as
`tatami-power-meter.service`, socket-activated by `/run/tatami/power.sock`,
with no capabilities, network or writable paths. It reads the package domains
at most once a second, answers every connection with "NAME ENERGY_UJ
RANGE_UJ" lines, and exits after a minute without one. Per-process power in
`power.rs` is a model, documented there and in Tatami's README; its tests pin
the split so it never attributes more than was measured.

`tatami-activity --print` prints one reading as text, useful on a machine
without a session. To look at the window without a desktop, run it on
GTK's Broadway backend (`gtk4-broadwayd :5`, then `GDK_BACKEND=broadway
BROADWAY_DISPLAY=:5 tatami-activity`) and open `http://127.0.0.1:8085`; set
`XDG_CONFIG_DIRS` to `desktop/tatami/config` for Tatami's look. For captures
at the screenshot VM's size, a headless sway (`WLR_BACKENDS=headless
WLR_RENDERER=pixman`, output 2560x1600 at scale 2) and `grim` work without a
GPU; a second `tatami-activity --pid PID`, `--lens ID` or `--search TEXT`
drives the open window, and its actions are on D-Bus at
`/org/tatami/Activity/window/1`. Component tests cover parsing, grouping and
the energy split. `nix build .#checks.x86_64-linux.activity-vm` boots a
disposable Tatami VM: Super+Ctrl+T must open the window floating, the power
meter must start from its socket as root and answer, a stand-in meter on the
same socket (a VM has no RAPL counters) must give a busy terminal processor
power in a reading, and Quit must end that process. The inspector's actual
Pause/Resume button must stop and resume every process in an application
group, with a screenshot after each state change. Its label and action
come from the same whole-selection state as the context menu. Reading real RAPL
counters as root needs physical hardware.

The same VM check exercises process keyboard commands with real table focus:
Shift+F10 and Menu open the process menu, Ctrl+C copies its command, and Delete
and Shift+Delete open cancellable confirmations. These keys run before the
search entry's type-anywhere forwarding only while focus is in the table.
Search-field Delete, cut, copy and its context menu keep their editing behavior;
typing from the table still searches. The test also confirms keyboard Quit
actually ends its disposable process. These component checks do not qualify an
ISO's Activity window.

The inspector follows the selected item, including removal of the last row.
The VM check verifies that quitting the selected process clears its inspector
instead of leaving stale Running text and statistics after the process exits.

## Keep Awake and USB wake

`tatami awake on|off|toggle|status` controls a session-owned user service with
real logind `sleep:idle:handle-lid-switch` block inhibitors. The saved intent
is in `$XDG_STATE_HOME/tatami/keep-awake` (normally `~/.local/state/tatami`).
It is restored at Tatami login, released at logout, and independent of Waybar
and workload applications. The service reports readiness only after verifying
its own inhibitor, restarts on failure, and checks for lost inhibition every
second. The bar checks actual inhibition every two seconds and shows a warning
when the requested protection is unavailable. Appearance reloads exclude this
service. Hypridle stays running and respects the idle inhibitor, preserving
explicit lock/sleep hooks.

Keep Awake blocks normal suspend, hibernation, idle actions, and lid-close
sleep; administrators can still deliberately bypass inhibitors. It cannot
prevent power loss or firmware/thermal shutdown. Do not infer protection from
a stopped idle daemon or promise uninterrupted operation through those events.

The `calamares.usbWake.enable` option defaults to true. Udev enables wake only
along USB keyboard/mouse ancestor paths, including hubs and controllers; a
oneshot reapplies the rules at boot/activation and before sleep. It leaves
unrelated peripherals and autosuspend policy alone. Turning the option off
removes the policy; existing kernel wake attributes reset on reconnect/reboot.

```sh
nix build .#checks.x86_64-linux.keep-awake .#checks.x86_64-linux.usb-wake --no-update-lock-file
python3 -m unittest discover -s tests -p test_usb_wake.py -v
systemd-inhibit --list
tatami awake status
```

The VM check exercises real logind/polkit inhibition, rejected suspend, holder
failure recovery, logind restart, boot persistence, disable, and failed-start
indicators. It never suspends the host. USB fixtures check ancestor traversal,
unrelated-device isolation, repeated application, and reconnect-like resets.
Physical USB wake must still be checked on each machine with Keep Awake off;
record keyboard/mouse, hub, dock, firmware, and sleep mode when diagnosing it.

## Network DNS and IPv6

Network applies DNS and IPv6 mode changes together through NetworkManager's
`Update2` D-Bus API, on its existing worker thread. The version guard rejects
concurrent profile edits. Other controls retain their `nmcli` path.
NetworkManager forbids IPv6 DNS addresses with `method=disabled`, so Network
stores suspended addresses in the profile's `user.data` key
`org.sekka.tatami.ipv6-dns` while off. The versioned value binds them to the
current IPv4 DNS list and both families' automatic-DNS flags. Invalid or stale
metadata refuses restoration until the user selects DNS again; it never
overrides an external edit. Other applications' keys and settings are retained.
`GetSettings` excludes secrets, and NetworkManager preserves existing secrets
for a secret-free update. No password is read to change DNS.

`nix build .#checks.x86_64-linux.network-dns-vm` exercises the actual window and
daemon for both IPv6 transitions, automatic/preset/custom DNS, changes while
off, reopening and daemon restart. It also runs the ignored
`network_profile_transactions` Rust test inside that disposable VM: stored WPA
secret and unrelated-setting preservation, a real concurrent version rejection,
and atomic backend validation failure. The fixture package only retains the
normal Cargo test executable; the UI uses the production Network package.
Autologin, software graphics and the private NAT make this component evidence,
not qualification of an ISO or physical network hardware.

## Simulated Wi-Fi

`nix/simulated-wifi.nix` gives a test VM two mac80211_hwsim radios. The first,
in a network namespace of its own, serves the test's networks with hostapd and
dnsmasq. The second, wlan1, is the computer's, managed by NetworkManager. The
Network window's VM check and the screenshots use it.

```sh
nix build .#checks.x86_64-linux.network-vm --no-update-lock-file
```

NetworkManager waits 25 seconds for wpa_supplicant to associate. Joining a
network while connected to another takes two scans: NetworkManager's, as it
leaves the first network, then wpa_supplicant's own. Two settings keep that
well inside the wait:

- `regtest=6` gives wlan1 one of hwsim's own regulatory domains, with 32
  channels. Under the world domain it has 89, most of them passive (S1G at
  902–927 MHz among them), and a full scan takes 9.5 s instead of 2.3 s.
- `networking.networkmanager.wifi.scanRandMacAddress = false`. With
  NetworkManager 1.58 and wpa_supplicant 2.12, a join can otherwise never
  happen. NetworkManager requests its scan with `AllowRoam=false`, which makes
  wpa_supplicant treat that scan's results as scan-only, then takes wlan1 down
  to give it a random scanning address. If that drops the scan before it
  starts, wpa_supplicant keeps the scan-only mark (`wpas_trigger_scan_cb` frees
  only the parameters of work that never started). Its own scan finds the
  network, but the results are ignored, and nothing else scans during
  activation, so NetworkManager fails the join after 25 s with
  `ssid-not-found`. hostap's master branch has the same code. Installed
  systems keep NixOS's default, randomization on; whether they hit this on
  real hardware hasn't been checked.

## Disk encryption

Genkan offers opt-in LUKS2 encryption of root and the optional swap partition,
with the same separate disk passphrase on both. Passphrases are validated in
both processes, carried by the existing private stdin protocol, held in
zeroizing Rust owners and passed to cryptsetup through an anonymous memfd on
stdin. They never enter command arguments, the generated flake, or an installed
key file. The GUI clears disk passphrase fields when encryption is disabled
and when installation starts. GTK's own editable buffers are not guaranteed
to be zeroized.

The helper chooses outer LUKS UUIDs and inner filesystem UUIDs before erasure.
It uses LUKS2 with Argon2id and a 16 MiB payload offset, reserves that overhead
in the layout, verifies container and filesystem identities, and closes its
own mappings after unmounting (including failure cleanup). UEFI keeps the
unencrypted ESP; encrypted BIOS adds a 1 GiB ext4 `/boot` after the 2 MiB BIOS
boot area. Root remains partition 2, swap partition 3 when selected; BIOS
`/boot` is numbered 4 with swap or 3 without it. GRUB reads plain boot files,
so it does not need to unlock LUKS2. Encrypted BIOS installations retain GRUB's
framebuffer (`gfxpayloadBios = "keep"`): returning to VGA text hid the initrd
unlock prompt when the VM's DRM driver took over. Swap stays RAM-sized after header overhead,
and its inner UUID remains the resume device. Encrypted hibernation has been
tried once by hand, on UEFI with Plasma (see the encrypted GUI installation
record below). Early console setup uses the selected keyboard for unlock.

Swap opens after root in the initrd: the configuration adds `After=` on
`systemd-cryptsetup@cryptroot.service` to `systemd-cryptsetup@cryptswap` as a
drop-in (crypttab has no ordering option). systemd-cryptsetup tries the
passphrases already typed before it asks, so swap opens with root's and never
asks. Opened at once, swap was also tried with a mistyped root passphrase, and
then each disk asked again. Opening them in turn adds one Argon2id unlock, about
two seconds, to each boot, and the two unlocks no longer need their memory at
the same time.

Root's filesystem appears only once someone types the passphrase, so the
configuration gives root `x-systemd.device-timeout=0`, systemd's way to wait
without limit for a device that needs user input. systemd-cryptsetup's
generator does this only for `/dev/mapper/cryptroot`, and root is mounted by
its filesystem UUID; without the option, the initrd gave up on that device
after systemd's default 90 seconds and stopped at a locked emergency console
with the prompt still showing.

The configuration sets `boot.initrd.luks.devices.<name>.allowDiscards = true`.
dm-crypt drops discard requests unless the mapping allows them, so the weekly
`fstrim` and Btrfs's default `discard=async` never reach the SSD, and the drive
keeps treating freed blocks as live data. `nixos-generate-config` emits only
the LUKS `device`, so relying on the generated hardware configuration repeats
the mistake. Omarchy shipped LUKS installs that way and had to retrofit them
([omacom/omarchy#5332](https://github.com/omacom/omarchy/pull/5332)); one
reporter's sync writes on a nearly full DRAM-less NVMe drive ran more than
twice as fast after the first trim.

Keep the Nix option as the only source of truth. That pull request's migration
also ran `cryptsetup --persistent refresh`, which writes the flag into the
LUKS2 header, where it outlives the configuration and takes another
interactive refresh to remove. Refreshing a passphrase-only mapping also needs
the passphrase, so it fails without a terminal. If installed systems ever need
this change, ship it as a configuration update that applies at the next boot.

Discards reveal which blocks are unused to anyone holding the raw disk; the
README and disk page explain this tradeoff. The installer opens mappings with
`--allow-discards` for formatting and testing, without a persistent header flag.

```sh
nix build .#genkan .#checks.x86_64-linux.storage .#checks.x86_64-linux.encrypted-storage --no-update-lock-file
```

The encrypted-storage component check runs the production partition/format/mount
phase on a marked disposable virtual disk for ext4, Btrfs and XFS, with and
without swap, and UEFI and BIOS layouts. It tests wrong passphrases, closing
and reopening containers, data persistence, and cleanup. It then boots an
encrypted root with Genkan's generated storage configuration and checks active
encrypted swap, non-zero discard granularity on both the virtual disk and
mapping, and `fstrim -v /`. The harness supplies the bootloader and Nix store:
this is not a full ISO installation or disk-only reboot, and does not validate
physical hardware or hibernation. The separate fixture accepts
`CALAMARES_TEST_ENCRYPT=1` for full image installation runs, and
`respin-tools qemu-test ISO --install` passes it through. On the installed boot
the tool waits for the splash's passphrase field (its amber edge, in a
screendump), keeps that frame as `unlock.png`, and types the fixture's public
test passphrase before it waits for the guest agent; `boot-installed` does the
same for an encrypted run. Genkan's test diagnostics add
`plymouth.ignore-serial-consoles` to the serial console they set up, so the
installed system shows the splash rather than Plymouth's text.

The [2026-10-21 full GUI installation record](docs/test-results/luks-gui-uefi.json)
covers an 8 GiB UEFI VM installed through Genkan with ext4, encrypted root and
swap, Aizome and Plasma. It includes two disk-only boots without the ISO or a
shared host store, wrong-passphrase rejection, graphical login to both desktops,
application use, file persistence and working TRIM. Installation used the ISO's
Xfce/X11 compatibility entry: Genkan's page rendering got stuck in the default
Plasma live session. That was GTK's rendering in Plasma; Genkan's window is now
Aizome's kit in an Aizome live session (see "Genkan"), which this record
predates. This run also found and fixed Aizome's omission from
`respin.referenceDesktops`; keeping its closure on the ISO avoids compiling the
default desktop in the live tmpfs.
It does not establish a full BIOS install, physical hardware support, encrypted
hibernation or an installed-system update. The record separates these limits
from the component checks above.

The [2026-10-24 encrypted installation record](docs/test-results/encrypted-splash-install.json)
covers installations from the ISO on UEFI and BIOS through `respin-tools
qemu-test --install` (the fixture driving Genkan's backend, not its window):
ext4, encrypted root and swap, then a disk-only boot that asked once for the
passphrase on the boot splash and passed the fixture's installed-system checks.

The [2026-10-24 encrypted GUI installation record](docs/test-results/encrypted-splash-gui.json)
installs through Genkan's window, in the default Plasma live session, which
rendered it on both firmwares: ext4 with Aizome and Plasma on UEFI, Btrfs with
Aizome alone on BIOS, encrypted root and swap on both. The installed systems
were then used through their own interfaces: the splash's prompt with a wrong
passphrase, Caps Lock and Esc, both greeters' sessions, applications, restart
and shutdown from Aizome's Toolchest and Plasma's launcher, and on UEFI a
hibernation to the encrypted swap and a resume through the splash. The UEFI
run found the 90-second device timeout described under "Disk encryption";
the BIOS run, from an ISO with the fix, waited 130 seconds at the prompt and
booted.

## System tuning and responsiveness

`calamares.tuning.enable` (on by default) applies
`installer/genkan/rust/system/tuning.nix`. That covers CachyOS-inspired kernel,
memory, I/O and ananicy settings, plus Ubuntu's lowlatency boot options and
mq-deadline for NVMe. Sekka also has its own ananicy rules: shells run at
nice 0, compilers at nice 3, and interactive AI harnesses at nice −4 with
normal CPU scheduling. A user service gives their child jobs separate systemd
scopes sharing a low-weight slice; the harness itself stays interactive.
`nix/scheduling/` also patches ananicy's thread/fork/exec handling, and
Aizome's keybinding/IPC launcher starts programs in `app.slice` rather than
leaving terminal builds in the compositor's scheduling group.
[docs/tuning.md](docs/tuning.md)
describes the policy, matching limits, patch maintenance and VM checks.

```sh
nix build .#checks.x86_64-linux.tuning .#checks.x86_64-linux.aizome-login --no-update-lock-file
nix build .#checks.x86_64-linux.tuning-policy --no-update-lock-file
python3 -m unittest discover -s tests -p test_agent_workloads.py
tests/responsiveness/run.sh measure LABEL
tests/responsiveness/run.sh compare BEFORE AFTER
```

The VM check boots the installed kernel with an emulated NVMe disk. It checks
the boot options, the preemption mode, both disk schedulers, and the priorities
of a terminal, its shell, and a compiler. The responsiveness harness measures a
real machine's live session under build load for about 15 minutes.
[docs/responsiveness.md](docs/responsiveness.md) describes it and records
ganymede's results. Per-application time slices and sched-ext schedulers are
held for later, in [docs/interactive-scheduling.md](docs/interactive-scheduling.md).

## Boot splash

Genkan writes `calamares.bootSplash.enable = true;` into every installation; the
installer has no choice to leave it out. The option turns on Plymouth with
Sekka's theme, from `installer/genkan/rust/system/boot-splash/`. Systems
installed before it keep booting without a splash until the option is set, and
an update doesn't set it. The module declares it as one of Yukimi's choices, so
Aizome's Settei (General → Startup, which proposes it in Yukimi), Aizome's
Yukimi Desktops page and `sekka-update --choose calamares.bootSplash.enable=true`
turn it on or off; turning it changes the initrd and kernel parameters, so it
stages for the next start. The splash shows the stacked lockup on the Night
ground, with a 2px rail under it in the crest's blue that fills as the computer
starts. When shutting down or
restarting, the label "Shutting down" or "Restarting" takes the rail's place. A
passphrase request gets the Aizome lock screen's field. Esc shows the boot
messages at any time, and after 15 seconds of starting, not counting time at a
passphrase prompt, the splash says so. The live media show the same splash
(`modules/installer.nix`), with `UseSimpledrm=2` as on encrypted systems: their
initrd has no GPU driver and may be copying the image to memory, so the splash
draws on the firmware's framebuffer at once and moves to the GPU when its
driver loads. They also name a serial console for boot logs, so they pass
`plymouth.ignore-serial-consoles`, without which Plymouth shows only text.

On a disk Genkan encrypted, the splash asks for the passphrase in the initrd.
Swap opens after root, with the passphrase root opened with, so one passphrase
opens both and a mistyped one is asked for again only once (see "Disk
encryption"). The initrd has no GPU driver on NixOS, and Plymouth waits
8 seconds (`DeviceTimeout`) for one before it draws on the firmware's
framebuffer, leaving the screen blank until then. It also passes over a
framebuffer at 640×480, 800×600 or 1024×768, expecting a native driver to
replace it, and GRUB leaves 1024×768 on BIOS. So the module sets
`UseSimpledrm=2` when `boot.initrd.luks.devices` is set: the prompt appears at
once at whatever mode the firmware set, and the splash moves to the GPU when
its driver loads after unlocking. Unencrypted systems keep Plymouth's default.
systemd's password agent doesn't pause Plymouth's clock or its progress
estimate the way `plymouth ask-for-password` does, so the theme stops the rail
and the hint's count while a prompt is up, then spreads what is left of the
estimate over what is left of the rail. Esc swaps the theme for Plymouth's text
view and back, which loads it again: the rail and the hint's count start over
from Plymouth's figures.

The module builds NixOS's Plymouth with three patches from `boot-splash/plymouth/`,
for what went wrong in the encrypted-boot-splash check when the GPU's driver took
over from the firmware's framebuffer or a passphrase was mistyped. None is in a
Plymouth release yet. [docs/upstream/plymouth](docs/upstream/plymouth/README.md)
has the first two as ported to Plymouth's `main` and sent upstream (plymouth!519
and !520), and says where each of the three stands and when Sekka can drop it.

- `keyboard-removal.patch`: Plymouth freed a display's keyboard without telling
  plymouthd or the splash, and the script plugin's `Plymouth.GetCapslockState()`
  went on reading it. plymouthd crashed in `ply_keyboard_get_capslock_state` in
  3 of 11 test boots with a wrong passphrase and Esc.
- `console-owner.patch`: Plymouth reads keys from the console terminal (NixOS's
  `vconsole.conf` has no `XKBLAYOUT` for evdev input), and only one renderer
  owns it. It was handed on only once no keyboards were left, so when the GPU's
  framebuffer device got a renderer before its DRM device, no renderer read the
  keyboard and nothing typed reached Plymouth, Esc included: 4 of 8 VM boots.
- `abandoned-prompts.patch`: a question stayed on the splash after whoever asked
  had hung up (`ply_boot_connection_on_hangup` only marked the connection). After
  a mistyped passphrase, systemd's agent gave up the request for a disk that got
  its passphrase another way, and the splash went on asking for an open disk.
  Plymouth's `main` already fixes this its own way (f3461296, e7fb0732), in no
  release yet.

`generate.py` outlines the theme's text from IBM Plex Mono, and `package.nix`
renders every piece at 1x, 2x and 3x. Plymouth's own scaling is off
(`DeviceScale=1`). The script picks 2x from 1600 pixels on the display's
shorter side and 3x from 3240, so nothing is stretched. Text it can't know
ahead, such as a passphrase prompt or a message, is set at run time in IBM
Plex Mono, the one font the initrd carries. Plymouth keeps the initrd's font
configuration after the switch to the installed system, so the module puts
the font at the same path there. Without it, that text comes out as empty
boxes.

`nix build .#checks.x86_64-linux.boot-splash-choice --no-update-lock-file`
evaluates complete installed Aizome configurations with the option absent,
off and on, using the local Aizome and Yukimi packages. It checks the JSON
choice Settei and Yukimi read, Plymouth's theme and boot parameters, and
standalone use without Yukimi. The packaged-helper tests in
`tests/test_sekka_update.py` also exercise enabling and disabling the splash,
restart planning when the initrd changes, invalid values, preserving custom
Nix expressions and restoring the configuration after a failed build. Their
Nix and activation commands are stubbed; these checks do not certify an
interactive Settei → Yukimi → Apply → restart or an ISO.

```sh
nix build .#checks.x86_64-linux.boot-splash --no-update-lock-file
```

The VM check boots at 1080p and at 4K (2x) and holds the splash until it has
looked at it. It covers the rail, a message, and a passphrase typed into the
field and handed back to whoever asked. It also covers Caps Lock, the Esc hint
and the messages Esc shows, the handoff to the login prompt, the restart and
shutdown labels, and a real power-off. Its screenshots are in the result.

```sh
nix build .#checks.x86_64-linux.encrypted-boot-splash --no-update-lock-file
```

The encrypted-boot-splash check runs Genkan's storage code on a disposable
disk, for UEFI and for BIOS, as the encrypted-storage check does. It then boots
the storage configuration Genkan generates, with the splash on and no GPU driver
in the initrd. It covers the prompt in the initrd, one passphrase opening root
and swap, the hint not counting time at the prompt, and the keyboard after the
GPU takes over: Caps Lock, an answer typed into a new prompt, and Esc. It also
covers a question going when whoever asked it does, the handoff to the login
prompt, and a restart through the splash. On the restart it covers a wrong
passphrase, asked for again for root alone, Caps Lock, Esc at the prompt, swap
opening without asking, no question left up, and an encrypted root left clean.
The harness supplies the bootloader and Nix store, so this isn't a full
installation.

The initrd Esc check recognizes the passphrase prompt in both views, requires
the graphical Sekka branding to disappear in the text view, then verifies the
graphical prompt returns. Absence is checked across all OCR variants of one
frame. It does not depend on particular boot-log lines remaining visible:
kernel/device messages can scroll those lines off the text console.

## Programs built for other distributions

Installed systems enable nix-ld (`programs.nix-ld.enable`, with
`lib.mkDefault`, in `installer/genkan/rust/system/prebuilt-binaries.nix`), so
programs built for other Linux distributions start. Without it, NixOS puts a
stub at `/lib64/ld-linux-x86-64.so.2` that prints an error and exits 127.
Editors and version managers download such programs routinely. Zed fetches
rust-analyzer, CodeLLDB, package-version-server and its AI agents, and Node.js
when there is no suitable one on PATH. VS Code's extensions bring their own
programs, and mise installs whole runtimes. This is a property of the platform,
so Sekka handles it once rather than in each editor. A per-editor fix, such as
putting Nixpkgs' rust-analyzer on PATH for Zed, covers one server in one
editor. Nixpkgs' FHS variants (`zed-editor.fhs`, `vscode.fhs`) run the editor
in a bubblewrap sandbox. nix-ld's README notes that setuid programs and other
sandboxes, `nix build` among them, don't work inside one.

nix-ld (Nixpkgs' 2.0.6) starts the program with the Nix store's glibc and the
libraries linked in `/run/current-system/sw/share/nix-ld/lib`. NixOS sets
`NIX_LD` and `NIX_LD_LIBRARY_PATH` for sessions. When they are unset, nix-ld
falls back to the same paths. They are unset for Zed's downloads: Zed starts
those with its own environment (`env: None` in `crates/languages/src/rust.rs`),
and Zed started from a launcher has no login shell's environment. nix-ld passes
the libraries to the loader as `LD_LIBRARY_PATH`. On x86_64 it then restores
the environment the program was given before the program's entry point runs,
so the programs it starts, such as rust-analyzer's cargo and rustc, don't
inherit them.

The libraries are Nixpkgs' default set for the module: glibc, libstdc++ and
libgcc_s, zlib, zstd, xz, bzip2, OpenSSL, curl, libssh, libsodium, libxml2,
acl, attr, and util-linux's and systemd's libraries. Sekka adds none. `readelf -d`
on rust-analyzer 2026-10-19, CodeLLDB 1.12.3, codex-acp 0.16.0,
package-version-server 0.0.10 and Node.js 24.22.1 shows that they need nothing
beyond glibc, libgcc_s, libstdc++, zlib, OpenSSL 3 and the libraries CodeLLDB
ships beside itself. The set is kept small on purpose. The loader searches
`LD_LIBRARY_PATH` before a binary's `RUNPATH`, so a library in the set replaces
one with the same name that a program ships beside itself. A system that needs
more adds them to `programs.nix-ld.libraries`. `programs.nix-ld.enable = false`
brings back the stub. Main's Plasma reference system already contains every
library in the set. The change adds only nix-ld itself (75 KB, with no
references) and a directory of links.

Not covered:

- 32-bit programs (`/lib/ld-linux.so.2`).
- Scripts whose first line names `/bin/bash` or another path NixOS doesn't
  have. `/bin/sh` and `/usr/bin/env` exist, and envfs would add the rest.
- Native Python or Node.js modules loaded by Nixpkgs' interpreters, which
  don't go through nix-ld.
- Graphical programs that need libraries outside the set.

The live session keeps the stub.

```sh
nix build .#checks.x86_64-linux.prebuilt-binaries --no-update-lock-file
```

The VM check puts the GitHub and nodejs.org builds of rust-analyzer, Node.js,
package-version-server and CodeLLDB where Zed puts them, in
`~/.local/share/zed`. It starts them as an account with an empty environment,
as Zed does, and from a login shell. It checks that:

- every library each one asks for is found, the ones above in nix-ld's set;
- Zed's `--version` check of rust-analyzer passes;
- rust-analyzer loads a Cargo project and the standard library, running
  Nixpkgs' cargo and rustc;
- the processes Node.js starts don't see nix-ld's libraries.

With nix-ld disabled, the check fails at the first binary with the stub's
message. It does not start Zed itself, and codex-acp was checked only with
`readelf`.

## Joining Wi-Fi networks

Installed systems and the live session join Wi-Fi through NetworkManager and
wpa_supplicant 2.12. Sekka patches wpa_supplicant
(`installer/genkan/rust/system/wpa-supplicant`). Without the patch, a switch
from one network to another can fail. As it leaves the first network,
NetworkManager gives the interface a random address for scanning, taking it
down and up, and asks wpa_supplicant for a scan with `AllowRoam=false`. It
then restores the address for the new network, taking it down again. If that
removes the scan before it starts, wpa_supplicant keeps treating the next
scan's results as scan-only, including those of its own scan for the new
network. It finds the network but joins nothing, and NetworkManager gives up
after 25 s.

In VMs with simulated Wi-Fi and NetworkManager's default address
randomization, 15 of 720 switches failed this way, among hidden and visible
networks alike. None of 288 failed with the patch, and none of 72 with
randomization off. The failure hasn't been reproduced on physical hardware.
The patch clears the scan-only handler when the interface goes down, as
wpa_supplicant already does for scan results that arrive while it is down. It
isn't in hostap yet. If hostap takes it, the patch will stop applying to
Nixpkgs' wpa_supplicant, and the module can go.

```sh
nix build .#checks.x86_64-linux.wpa-supplicant-scan --no-update-lock-file
```

The check pauses wpa_supplicant in a disposable VM while a D-Bus scan request
with `AllowRoam=false` and wlan1 going down both wait for it, so the scan is
removed before it starts. It then requires `SelectNetwork` to join. It also
checks that each of the live session's boot entries and an installed system
start the patched wpa_supplicant over D-Bus.

## Omarchy's fish configuration

Terminals open in fish, set up as Omarchy sets it up, wherever Aizome is
installed: `calamares.fish.enable` (`installer/genkan/rust/system/fish`,
imported with the application catalog) defaults on when `calamares.desktops`
has Aizome. It was a catalog application; it isn't one any more. Other
desktops keep bash, as Omarchy does (its fish is the opt-in `omarchy-fish`),
and Tatami follows Omarchy; GNOME, Plasma, Xfce and Hyprland stay stock. The
handover is system-wide, so with Aizome beside another desktop, that one's
terminals open fish too. Yukimi offers the setting (Terminal shell) to turn
it off with Aizome or on without. `calamares.applications` still accepts
`"fish"`, which a system that chose it keeps and which turns the setting on;
the manifest and Yukimi's Discover no longer list it.

The setting builds Omarchy's `omarchy-fish` package
(`installer/genkan/rust/system/fish/package.nix`) as omarchy-pkgs'
`pkgbuilds/omarchy-fish/PKGBUILD` does: the omarchy-fish and fzf.fish releases
it names, whose tarballs match its SHA-256 sums, in fish's vendor directories,
with omarchy-fish's history search replacing fzf.fish's. The PKGBUILD's
dependencies (eza, mise, zoxide, starship, fzf, fd, bat) come from the
applications' Nixpkgs. `starship.toml` beside it is
Omarchy's prompt, unchanged; fish exports `STARSHIP_CONFIG` for it unless the
person has a `~/.config/starship.toml`. The module writes an absolute shell
path to `/etc/xdg/aizome/hotaru-shell`, including when Bash is selected.
Hotaru reads it for each new pane; an explicit `shell` in its TOML configuration
takes precedence. Without this system file, standalone Hotaru prefers Fish
on PATH, then `$SHELL`, then `/bin/sh`. Foot starts bash, which hands over.

Omarchy keeps bash as the login shell, and `omarchy-setup-fish` gives
`~/.bashrc` a test that starts fish. The module puts the same test at
the start of `/etc/bashrc`'s interactive part. It skips root, `bash -c`, bash
started from fish or directly by Hotaru, and shells with `SHLVL` above 1, so `nix develop` and
`nix-shell` stay in bash. NixOS's `ls`, `ll` and `l` aliases are removed from
fish, where Omarchy has none and its `ls` function would be hidden. NixOS's
fish module still generates completions from each installed package's manual
pages. These are small local builds, which Determinate Nix downloads instead
when Sekka's cache has them; the media's Aizome reference systems include
fish.

Hotaru sets `HOTARU_SHELL_PARENT` to its own PID on its PTY commands. Bash
compares this with its parent PID before handing over, preserving an explicit
Bash choice without suppressing the handoff in other terminals launched from
Hotaru that inherit the variable.

```sh
nix build .#checks.x86_64-linux.fish-default .#checks.x86_64-linux.fish --no-update-lock-file
```

`fish-default` evaluates where the setting is on: Aizome alone or beside
Tatami, the former application with Tatami, and not Tatami or Plasma alone or
Aizome with it turned off, with the Yukimi choice and the manifest. It also
checks the Hotaru default when Fish is independently installed and disabled
as the terminal default. `fish`
logs in on a disposable VM's console, on a system that chose the former
application. It checks that bash handed over to fish, with Omarchy's
settings, functions, fzf.fish bindings, zoxide, mise, eza and prompt, and
that `cd` falls back to zoxide. `bash -c`, root's interactive bash, and bash
started from fish stay in bash. `genkan-keyboard` checks that Hotaru and foot
run fish in an Aizome session and that Hotaru honors both the system default
and its per-app override.

To follow Omarchy, compare the PKGBUILD and Omarchy's `config/starship.toml`
with these files. Update the tags and hashes
(`nix flake prefetch github:omacom-io/omarchy-fish/v<version>`), then run the
check.

## Releases

`.github/workflows/release.yml` builds and publishes an ISO. Its only trigger
is a manual dispatch from `main`, naming an existing `v`-prefixed tag whose
commit is reachable from `main`:

```sh
git tag v0.1.0-preview.1 <commit on main>
git push origin v0.1.0-preview.1
gh workflow run release.yml --ref main -f tag=v0.1.0-preview.1
```

It checks out the tag, runs `nix flake check` and the ISO's own checks (see
below) and builds `.#iso` without updating the lock, creates checksums and a source manifest, uploads assets into
a draft release, then publishes it as a prerelease. It uses the repository's
`GITHUB_TOKEN` with `contents: write`. Nothing creates tags, and no push, pull
request or schedule starts it. It does not push to the binary cache.

GitHub limits individual release assets to 2 GiB. `scripts/prepare-release.py` keeps a smaller ISO whole or splits a larger one into 1900 MiB parts. Release notes include Linux/macOS and Windows reassembly instructions. `SHA256SUMS` verifies downloadable parts; `ISO-SHA256SUMS` verifies the reconstructed image. Failed uploads leave a draft to inspect, not a partially published release. The script refuses to overwrite an existing output directory.

### Building an ISO

`.github/workflows/iso.yml` builds `.#iso` on the builder, from `main`, and
runs the ISO's own checks, `legacyPackages.x86_64-linux.iso-checks`: every
prebuilt desktop system and path list on the media against Genkan's desktop
inventory, store integrity, copy-to-RAM and its initrd, and the offline
application cache. Only its **Run workflow** button (Actions, "Build and check
Sekka's ISO") starts it:

```sh
gh workflow run iso.yml --ref main
```

Pull requests and main leave these checks out: evaluating the media means
evaluating the installer and its seven installed systems, which took 221
seconds of single-threaded evaluation, five times any other check
(2026-11-03). The nightly runs them after its other checks (see
[Nightly builds](#nightly-builds)), and
`nix build .#iso-checks.desktop-references` runs one of them. The
workflow publishes nothing and holds no secrets; the image stays rooted on the
builder with main's generations, and the job summary gives its path and
SHA-256. Qualification and publication still happen on a workstation (see
below).

### Nightly builds

`.github/workflows/nightly.yml` runs only when dispatched, on `main` only:
from its **Run workflow** button (Actions, "Check and cache nightly Sekka"),
or with

```sh
gh workflow run nightly.yml --ref main
```

It has no GitHub `schedule`. In October and early November 2026, GitHub
created every scheduled run 3½ to 10 hours late and dropped 7 of 22 days
outright, while the builder picked each one up within seconds. Instead,
`callen`'s crontab on wx-workstation dispatches it at 4:17 AM. Cron runs in
the host's time zone, `America/Chicago`, so the time follows daylight saving:

```crontab
# Sekka nightly: dispatch .github/workflows/nightly.yml (DEVELOPERS.md, "Nightly builds").
17 4 * * * mkdir -p "$HOME/.local/state/sekka-nightly" && { date -u +\%FT\%TZ; GH_TOKEN="$(cat "$HOME/.config/sekka-nightly/gh-token")" /usr/bin/gh workflow run nightly.yml --repo bitemyapp/sekka --ref main; } >> "$HOME/.local/state/sekka-nightly/dispatch.log" 2>&1
```

`~/.config/sekka-nightly/gh-token` (mode 600) holds the fine-grained personal
access token `sekka-nightly-dispatch`. It is limited to `bitemyapp/sekka`,
with Actions read and write plus the required Metadata read, and has no
expiry, so the nightly can't lapse unnoticed. The token must be in that file
because cron can't reach the desktop keyring, where `gh auth login` keeps its
token. Each dispatch appends a timestamp and any error to
`~/.local/state/sekka-nightly/dispatch.log`. A missing or revoked token shows
up there, and as no nightly run in Actions. To replace the token, generate one
with the same scope and overwrite the file.

The job runs on the builder. It first brings every input in `flake.lock` up
to date (`nix flake update`) and commits that, if anything moved, on top of
`main`. Every run builds the candidate's checks with nix-fast-build (see
[The builder](#the-builder)), then evaluates every other output with
`nix flake check --no-build`, which pull requests and main skip, then builds
`.#iso` and the ISO's checks (`legacyPackages.x86_64-linux.iso-checks`), which
pull requests and main leave out: the installer image is still checked every
night, on that night's inputs, in one `--keep-going` build without a retry.
Every other check runs even after one fails, and the failed ones
run once more, so a VM test losing a timing race once doesn't hold back
upstream security fixes; a check that fails twice, or fails to evaluate, stops
the update. The first attempt's passing checks stay rooted, and the second
attempt builds only the checks that still have no result.
`scripts/ci-retain.py --retry-failed` finds those itself after a failed first
attempt: it evaluates the checks once more and asks the store which of their
outputs are valid, then builds the rest by derivation. It reads no report from
the first attempt, so the retry is the same with nix-fast-build and on a runner
image without it (see [The builder](#the-builder)). The run's warning
names the checks that needed the retry: they are flaky, and need fixing like
any failure. Then, in this order and only if each step
succeeded:

1. `nix run .#push-cache` publishes Sekka's packages for that revision to
   cache.sekka.computer.
2. `scripts/check_cache_coverage.py .#uta .#installed-systems` follows, from each
   desktop's installed system, the one with every desktop, the one with the
   redistributable catalog applications and those with NVIDIA's driver,
   everything
   none of cache.nixos.org, Sekka's, numtide's and Determinate's caches has,
   as a system with an empty store would. It fails if any of it would be
   compiled rather than written locally (configuration), copied into place
   without a compiler (as Determinate Nixd is from its download) or fetched.
   A compiler's runtime libraries alone (the `lib` and `libgcc` outputs,
   which hold GCC's) are not a compiler.
   Unfree applications whose licences forbid redistribution (Chrome, VS
   Code and the like) aren't covered: they can't be published, so systems
   that have them repackage their vendors' downloads.
   Cached outputs are also checked independently: the gate follows their runtime
   references across all four caches. A reference missing from every cache must
   have a valid derivation for that exact output; it and its affected cached
   ancestors are classified with their build inputs, because Nix can rebuild
   those ancestors too. This preserves local assembly such as Determinate Nixd
   without allowing a missing reference to hide compilation. The report counts
   build fallbacks separately from available archives.
   Archive probes check existence and advertised length with bounded requests;
   they do not download the closure or verify archive contents. Nix verifies
   signatures and hashes when a client substitutes those paths. Missing recipes,
   missing or truncated archives, and cache query errors stop promotion.
   `--cache URL` can override the cache list for diagnostics;
   `checks.x86_64-linux.cache-coverage` exercises isolated file and HTTP caches,
   cross-cache closures, and real Nix fallback in a fresh store.
3. It pushes the revision to `main` (a fast-forward; if `main` moved during
   the build, the input update waits for the next night) and to `nightly`.
   Installed systems update to `nightly`, so they only ever reach a revision
   that passed and is cached. `nightly` is force-pushed when `main` moved
   past an earlier input update.
CI stops after caching and moving the checked revision. It never invokes
`publish-nightly` and receives no credentials for `sekka-downloads`.
Nightly ISO publication is a separate workstation operation after testing the
exact image through installation, disk-only boots and desktop interaction.
A successful build or component test is not publication approval.

The workstation uploader requires an independently audited, machine-readable
[qualification report](.agents/skills/sekka-iso-qualification/references/release/report.md)
for the exact ISO. From the clean candidate checkout, whose commit is reachable
from the fetched `origin/main`:

```sh
nix run .#publish-nightly -- validate ISO_DIRECTORY QUALIFICATION_DIRECTORY
nix run .#publish-nightly -- publish ISO_DIRECTORY QUALIFICATION_DIRECTORY
```

Validation binds the ISO to that revision's evaluated immutable Nix output,
SHA-256/size, lock and workstation, checks all Q0–Q7 results and dynamic desktop
inventories, and rehashes referenced evidence. Keep the tested store output alive
with its build symlink; rebuilding after testing starts a new qualification.
Structural validation cannot decide whether the screenshots prove a result or
the feature inventory is complete; independent evidence review is still required.
CI is rejected. `validate` and `audit-digest` never access R2.

Each published image has an immutable `nightly/builds/DATE-REVISION/` folder
with ISO, `SHA256SUMS`, `flake.lock`, `manifest.json`, `publication.json` and
`qualification/` report/evidence. Existing prefixes are rejected. A conditional
claim prevents concurrent writers from reusing a path; failed/uncertain uploads
remain reserved and unindexed for review, not automatic retry or cleanup.
Object sizes/checksum metadata are checked before a conditional update of
`nightly/builds.json` exposes the build. Index conflicts fail without pruning.
Retention keeps seven builds and deletes only exact objects indexed by dropped
builds, preserving unrelated/unindexed objects. The manifest links its report
and lists its exact objects; existing Kakehashi/site fields remain unchanged.
Q8 still requires independently downloading/hashing the public bytes and checking
the actual download page and Kakehashi. Unpublished builds keep populating cache.

`nix build .#checks.x86_64-linux.publish-nightly` exercises the fail-closed gate,
source binding, transfer failures, concurrent-write conflicts and scoped retention
with synthetic data and no network or credentials. R2's conditional writes are
documented in its [S3 extensions](https://developers.cloudflare.com/r2/api/s3/extensions/).

`downloads.sekka.computer` is the bucket's custom domain, served through
Cloudflare. Cloudflare's cache keeps no file over 512 MB on this plan, so ISOs
always come from R2, whose egress is free. A build's files are marked
immutable, and `builds.json` is marked `no-cache`.

sekka.computer/download/ lists the builds through the download worker (see
Website): it keeps `builds.json` in each Cloudflare data centre's cache for
five minutes, so a new build appears within five minutes of its upload without
a new deployment, and R2 sees at most one request for the list per data centre
in that time.

The workstation upload uses an R2 API token with Object Read & Write on
`sekka-downloads` alone, supplied locally as `AWS_ACCESS_KEY_ID` and
`AWS_SECRET_ACCESS_KEY`. Keep it outside the repository and CI. Remove the
obsolete `R2_ACCESS_KEY_ID` and `R2_SECRET_ACCESS_KEY` secrets from the GitHub
`nightly` environment; keep all three `CACHE_*` secrets for nightly builds.

The cache push needs the cache's signing key and a second R2 token, with
Object Read & Write on `sekka-cache` alone, as the `nightly` environment's
`CACHE_SIGNING_KEY`, `CACHE_R2_ACCESS_KEY_ID` and `CACHE_R2_SECRET_ACCESS_KEY`.
The job writes the key to a private temporary file for `push-cache` and
removes it; without these secrets the nightly fails before moving anything.

```sh
gh secret set CACHE_SIGNING_KEY --env nightly --repo bitemyapp/sekka < ~/.config/sekka-cache/cache.sekka.computer-1.sec
gh secret set CACHE_R2_ACCESS_KEY_ID --env nightly --repo bitemyapp/sekka
gh secret set CACHE_R2_SECRET_ACCESS_KEY --env nightly --repo bitemyapp/sekka
```

### Caching main

`.github/workflows/cache.yml` runs on the builder for every push to `main`
(each merged pull request) and from its **Run workflow** button (Actions,
"Check and cache main"). A push runs it once, for its last commit, however
many commits it brings: a rebase merge of several builds only the one it ends
on. One run builds at a time; while it does, GitHub keeps only the newest
waiting run and cancels older ones, so a burst of merges builds the first and
the last.

It builds `.#uta` first, so a kit or Sukumo change that breaks Uta fails by
name (see [Aizome](#aizome)), then builds every check on the revision as
merged, without updating inputs (nix-fast-build, see [The builder](#the-builder)); its `uta-rustypipe` check confirms, in the
build sandbox, that RustyPipe is enabled. Nothing of Uta runs in the job
itself, which goes on to hold the cache's secrets.
`nix run .#push-cache` signs and uploads the packages, including Uta and its
source, to the `sekka-cache` R2 bucket. `scripts/check_cache_coverage.py .#uta .#installed-systems`
then verifies that a fresh store can download Uta and the installed systems
without compiling them. The nightly uses the same build, upload and coverage
checks. Uta remains excluded from the ISO preload list. A failed build or check
stops the job. It builds no ISO, moves no
branch and publishes no download; machines following `main` substitute its
packages instead of building them, and the next nightly finds them already
built. It uses the `nightly` environment's three cache secrets, and fails
before building if any is missing. The nightly's own push to `main` starts no
run: the workflow token's pushes start no workflows, and the nightly publishes
that revision itself.

### Aizome's VM checks on main

`.github/workflows/aizome.yml` runs Aizome's own VM checks
(`legacyPackages.x86_64-linux.aizome-checks`, see [Aizome](#aizome)), which
`nix flake check`, pull requests, "Check and cache main" and the nightly all
leave out. It runs on the builder for every push to `main`, once a day on
GitHub's schedule (12:17 UTC), and from its **Run workflow** button (Actions,
"Aizome's VM checks") or with

```sh
gh workflow run aizome.yml --ref main
```

The daily run is for the nightly's input update, whose push starts no
workflow. GitHub creates scheduled runs hours late and drops some (see
[Nightly builds](#nightly-builds)). Nothing waits on this run, so a late one
costs nothing, and after a dropped one the next push to `main` checks the same
inputs. One run builds at a time; while it does, GitHub keeps only the newest
waiting run.

The workflow holds nothing back. It publishes nothing, holds no secrets and
moves no branch, and neither a pull request nor the nightly waits for it. A
failing check is a red run on the commit in Actions. GitHub notifies whoever's
push started the run and, for the daily run, whoever last changed the
workflow's `cron` line, each by their own notification settings.

`scripts/ci-named-checks.py` evaluates the set once and builds every check in
one `nix build --keep-going`, through the retention wrapper (group
`main-aizome`, see [The builder](#the-builder)). Every check runs even after
one fails, and none is retried. It then asks the store which outputs are
valid. A failed build leaves what it wrote at its output path, so the path
being there says nothing. The run's summary lists every check by name with its
result and time, failures first. Each failed check also gets:

- an error annotation on the run, which names the check and its derivation;
- its own log, folded under its name in the step's log;
- the last 40 lines of that log in the summary.

The log is the check's own lines from the build's output, picked out by the
derivation name Nix puts before each line. A job cannot run `nix log`: its
container has the store and the daemon's socket but not `/nix/var/log`. On the
builder itself, `nix log` with the derivation the annotation names gives the
whole log, and the failed check's output path keeps what the run wrote, such
as screenshots, until the check is built again or the store is collected.
GitHub shows at most ten annotations from a step; the summary and the log name
every failure.

A check whose derivation passed before is not run again, and the summary says
so ("passed before, not run again"). A push that changes nothing the checks
are built from costs the evaluation, about ten seconds, and the failing checks
again if there are any.

On wx-workstation on 2026-11-22, with main at 279bdcff, the Aizome package
built and every check that uses Aizome's module made to run again:

- One run took 19 minutes 49 seconds. 31 of the 33 checks were done within
  three minutes. `settings` took nine minutes, and `idle-inhibit`, which sits
  through real idle time in one VM, 19 minutes 41 seconds.
- 16 VMs ran at once for the first two minutes, the 16 builds the image allows
  a slot (`max-jobs = 16`), each a guest with 4 GiB and four cores. After
  three minutes there were two, after nine, one. The VMs held 17.5 GiB at
  their peak, and the load reached 24 on 128 threads.
- Two runs at once, one in each slot, took 19 minutes 54 seconds and
  19 minutes 47 seconds, with 32 VMs, 32.9 GiB and a load of 30 at their peak.
- Evaluating the 33 derivations took 10 seconds and 8.2 GiB.
- No passing check failed in the 75 times one ran across those three runs,
  which is why the job retries nothing.

### Trusted pull requests

`.github/workflows/pr.yml` builds and tests open, non-draft PRs targeting
`main`, on opening, new commits, reopening and marking ready for review.
Only branches in `bitemyapp/sekka` are eligible. The author, triggering
developer and rerun initiator must each currently have repository write or
admin permission (GitHub maps maintain to write). A prior contribution,
organization membership or a label alone does not grant access. Fork PRs
are excluded; a maintainer can review and bring a contribution onto a branch
in this repository before testing it here.

The workflow and trust script come from immutable main workflow source,
using `pull_request_target`. The GitHub-hosted permission gate never loads
PR code. Both permission gates initially check out only
`scripts/check-pr-trust.py`, from the immutable workflow SHA; the builder's
checkout also takes `scripts/ci-retain.py` from there and keeps it outside the
workspace. They verify the head and base parents of GitHub's merge commit.
The x86_64 job selects one of wx-workstation's two `sekka-builder` slots.
The aarch64 job selects the QN10's `sekka-builder-arm64` slot. While the
ARM flake outputs are being introduced, PR #458 exercises both architectures.
After queueing, each isolated builder rechecks trust, then expands the full
checkout at exactly that merge SHA with credentials persistence disabled. PR
code then runs only in Nix's evaluator and the daemon's build sandbox: the
retention wrapper beside the GC roots main's jobs share is main's. Build jobs
have a read-only token, no publishing environment or secrets, and publish no
cache or ISO. Ordinary PR-owned workflows remain rejected by the runner's
admission hook.

Each job builds native Uta and every check under its `checks.<system>` with the
existing lock, including package check phases and the component VM checks;
each check starts building as soon as it is evaluated. One push reports every
failing check, and the passing ones stay rooted for the next push. The
separate `aizome-checks` (run on `main`, see
[Aizome's VM checks on main](#aizomes-vm-checks-on-main)) and `iso-checks`
legacy outputs, the evaluation of the
flake's other outputs (the nightly's) and actual ISO installation/hardware
qualification remain separate. Results
from all selected architectures appear on the tested PR head as
`Trusted PR / build and tests`. A newer
push cancels the previous run. To check an already open PR, dispatch from
main: `gh workflow run pr.yml --ref main -f pr=233`. If the head or base
changes while queued, dispatch again against the new merge.

`nix build .#checks.x86_64-linux.pr-ci` exercises trust rejection, merge
identity, API failures, runner admission, Git object reuse with private
candidate state, the retention wrapper and its bounds, and the report of
named checks, and lints the build, ISO, Aizome and release workflows. Enabling
this workflow requires deploying the updated runner image below; the former
admission hook rejects all pull-request events. Release publication remains
manually disabled.

### The builder

Jobs run on wx-workstation (Ubuntu, Docker, Determinate Nix) through
`nix/runner.nix`, the `runner` package:

- Two supervisor containers each register one disposable runner at a time.
  `sekka-runner-supervisor` owns slot `1`; `sekka-runner-2-supervisor` owns
  slot `2`. Both advertise `self-hosted`, `linux`, `x64` and `sekka-builder`.
  GitHub can assign any admitted workload to either available slot: two PRs,
  two main/nightly jobs, or a mixture can run together, subject to the
  workflows' existing concurrency groups. Neither slot reserves capacity for
  a particular workflow or promises priority ordering.
  Only the supervisors read the registration token; jobs never see it.
  Through Docker's socket each supervisor is as powerful as root on the
  builder, so it runs only its immutable script.
- Each job gets a fresh container, as uid 30500, with every capability
  dropped, `no-new-privileges`, a read-only root, and a tmpfs `/tmp` and
  throwaway volume for its home and workspace, both gone with the job. It sees
  the host's Nix store read-only and the daemon's socket. Two dedicated cache
  directories are also mounted: writable GC roots and read-only Git objects.
  It sees no Docker socket, `/dev/kvm` or host home directories. Its builds run
  in the daemon's own sandbox as an untrusted user, which cannot add
  substituters or change trusted settings.
- Before the first step, the runner's job-started hook admits
  `workflow_dispatch`, `schedule` and `push` on `refs/heads/main` of
  `bitemyapp/sekka`: workflows only maintainers can start or change, and
  pushes to `main`, which only they can make. It also admits the specific
  `pr.yml` workflow from main on `pull_request_target`, after that workflow's
  trusted-developer gate. For anything else, such as a pull request's own
  workflow, it kills every process of the job but the runner,
  so even `if: always()` steps never run, and the job fails. Both slots use
  the same admission policy, including the manual PR-check entry point.
- The repository requires approval before any workflow from an outside
  contributor's pull request runs (Settings, Actions, General: "Require
  approval for all external contributors"). The workflow token defaults to
  read-only and cannot approve pull requests.

Know its limits. Builds happen in the host's daemon, so the job container's
memory and CPU limits do not cap them. The daemon takes `max-jobs` and `cores`
from its client. Nix's default, one at a time, made the first nightly build
its 3,400 derivations in sequence, an hour and a half where most of them could
run together. Each slot permits 16 builds with 16 cores per build, keeping the
single runner's former allowance of 32 derivations when both slots are busy; a
job running alone gets 16. Compare a lone nightly's check time with earlier
nightlies (9 to 15 minutes in early November) before raising it.
These are per-client limits, not a global host CPU or memory reservation.
Each evaluator container retains its 32-CPU/64-GiB limits; build processes
and VMs still need separate headroom on the host. Keep the initial deployment
at two slots and measure CPU, available memory, pressure and queue time
before adding any more.

On 2026-11-08, during a PR's evaluation and compilation on the 64-core,
128-thread, 250-GiB workstation, CPU idle was 86–99%, available RAM was
146–169 GiB, and memory pressure and swap traffic were essentially zero.
The evaluator used about 41 GiB. In the latest 100 Actions runs, 32 successful
PR builds had a median 17.3-minute execution time and queue waits up to
56 minutes. This motivates overlapping two jobs; it is not a worst-case
capacity measurement for concurrent cold builds.

The PR, nightly and main-cache jobs set `GC_INITIAL_HEAP_SIZE=34359738368`
(32 GiB) for the Nix client's Boehm garbage collector. Nix's default initial
heap is 4 GiB. A 16 GiB heap improved individual checks, but the complete
flake's live configurations outgrew it and resumed frequent collections,
spending most of their CPU time in collector workers before builds began.
The larger initial heap trades memory for fewer collections within the job
container's 64 GiB allowance. This job environment setting takes effect on the
next run without redeploying the runner or restarting the host's daemon.

The job image also sets Determinate Nix's `eval-cores = 8`, which evaluates
independent checks in parallel; it changes neither build jobs, build cores nor
check coverage. A job's client reads no `nix.conf`, so without it evaluation
uses one worker. On wx-workstation on 2026-11-02, full flake evaluation
(`nix flake check --no-build`, evaluation cache off, as in a fresh job) took
197–202 seconds with one worker at 34.7 GiB peak RSS and 59–87 seconds with
eight at 38–45 GiB, within the job container's 64 GiB; 16 workers were slower
than eight. The image is the one place Nix settings live: a workflow's
`NIX_CONFIG` would replace its whole value, not add to it.

Pull requests, main and the nightly build the checks with nix-fast-build, not
`nix flake check`, which evaluates every output before building anything and
evaluates the ISO, installed systems and other packages it doesn't build: on
2026-11-03, under load from other work, `nix flake check --no-build` took 151
seconds on main against 81–95 seconds for the checks alone. nix-fast-build
evaluates `checks.x86_64-linux` alone, in nix-eval-jobs workers, and builds each
check as soon as its derivation is known, so a long build such as Aizome's
starts within seconds. The workers run upstream Nix's evaluator (`eval-cores`
doesn't apply) as separate processes; `scripts/ci-retain.py` starts twelve, each
with a 2 GiB initial heap rather than the job's 32 GiB and restarted past 4 GiB.
Together they peaked at 25.6 GiB with eight workers and 48.6 GiB with sixteen.
Builds go through the job's Determinate client, sixteen `nix build` processes
of one build each: the 16 at a time the image allows each of the builder's two
slots (`max-jobs = 16`, above). On a runner image
without nix-fast-build the wrapper runs `nix flake check` instead, and says so
in a warning. wx-workstation's image is one, as of 2026-11-24: it was built on
2026-11-08, the day before nix-fast-build joined `nix/runner.nix`, and gets it
with the next image update ([Setting up the builder](#setting-up-the-builder)).
The nightly still evaluates every output, with `nix flake check --no-build`.

The nightly's second attempt costs one more evaluation of the checks, and only
after a first attempt that failed: 31 seconds and 36.5 GiB at its peak for
main's 111 checks, with the job's 32 GiB starting heap and eight evaluator
threads (wx-workstation, 2026-11-24).

Emulating pull request jobs on wx-workstation on 2026-11-03 with PR #269's
branch (these changes and Aizome's dependency split together), alternating
with main at 41fdd11d (`nix flake check` with eight evaluator threads and the
ISO's checks) at load 4–43 from other work:

- With every check already built: 34–43 seconds, against 87–113 seconds.
  Retention added about a second, every derivation's inputs already recorded.
- With one VM check to rebuild (128 seconds): 140 seconds with nix-fast-build,
  168 with `nix flake check`, which starts building only after evaluating
  everything.

Those runs used sixteen build processes of two builds each, for the single
runner slot of the time.

A job's container is on Docker's default network: it reaches the internet, the
LAN and services on the host. The admission hook and pull request approval keep
untrusted code from getting that far. Each build leaves its closure in the
host's store. `scripts/ci-retain.py` runs the ordinary `nix build`,
`nix flake check` or nix-fast-build with out-links below
`/nix/var/nix/gcroots/sekka-ci`, mounted at that same absolute path in the job
and on the daemon's host. It retains the
results plus existing outputs of their derivation closures: otherwise a VM
check's tiny success marker would keep neither its VM image nor compiled
build dependencies alive. This does not globally enable `keep-outputs`, skip
checks, or treat a failed build as successful. nix-fast-build links every
check on its own, and a failed `nix flake check --keep-going` links the checks
that passed too, so their inputs are kept for the rerun; a failed `nix build`
links nothing. nix-fast-build's evaluation roots stay in the generation while
it runs. Rooting
inputs is best effort: if Nix can't list them, the results stay rooted, the
job warns, and a passing build stays green.

Retention is separate for main and PR work, and for Uta, checks, published
packages, the ISO and Aizome's VM checks. Each group keeps two successful main generations or four successful
PR generations, expiring after seven days; the newest successful main
generation is kept until replaced. Failed generations last a day, one per main
group and two per PR group. Below 200 GiB of free store space, the daemon's
own collection target (`max-free`), each group keeps only its newest successful
main generation, so PR results go first and the daemon can reclaim the rest.
The host is shared, so free space is the budget, not a byte quota of Sekka's
own. One generation of the flake's checks roots about 33,600 build inputs,
94 GiB of store paths (2026-11-02). Generations at the same Nixpkgs share
nearly all of it; an input update starts a new set. Listing those inputs took
11–13 seconds, nearly all of it Nix's queries (the links take 0.4 s), so the
wrapper records each derivation's inputs, gzipped, in `.closures` beside the
groups right after it builds, and runs that build the same derivation reuse the
record: a run queries only what it builds for the first time. Records unused
for a week expire. The job-start hook and each build prune these bounds, so a cancelled job
cannot leave roots indefinitely while the runner is in use. A lock covers only
pruning and creating a generation; each build holds its own generation's lock,
so a build in progress is never pruned and concurrent jobs never wait on one
another. Package publication uses the same wrapper to retain its outputs and
build inputs.

The supervisor passes `SEKKA_CI_ROOTS` only together with the roots mount.
Without it, as on a runner deployed before this mount existed or a
maintainer's machine, the wrapper runs plain `nix build --no-link` or
`nix flake check` with the same status, and roots nothing.

Both slots share the host's Nix daemon, `/nix/store` and bounded GC roots.
Downloaded packages and completed build outputs are therefore reusable by
either slot, regardless of which slot produced them. The per-generation
locks protect both active builds from pruning; retention groups distinguish
main and PR lifetimes, not separate artifact stores.

Separately, each supervisor maintains a Git source-history cache under
`/var/cache/sekka-ci-git/{1,2}/repository.git`, fetching only main between
its jobs. Each job mounts only its slot's directory read-only at
`/var/cache/sekka-ci-git` and seeds a private Git repository using object
alternates. A refresh/repack on one slot cannot remove objects used by the
other slot. A lifetime `flock` in each slot directory rejects a duplicate
supervisor, and a restarted supervisor waits for its surviving job before
refreshing that slot's cache. Only these Git objects are duplicated, not
packages or build artifacts.

`actions/checkout` still fetches the exact workflow/admitted merge SHA and
cleans the workspace; refs, configuration, credentials and working files
never persist between jobs. A failed cache refresh falls back to checkout
fetching missing objects. No job may write the object cache. The old flat
`repository.git` is unused after migration and may be removed once the old
runner has finished.

`checks.x86_64-linux.ci-cache` uses the actual runner client and an untrusted
user in a disposable VM. It collects garbage and verifies that results and
compile-only dependencies survive, including those of the passing checks of a
failed `--keep-going` run and of a failed nix-fast-build run. It also reuses
checks with builds disabled and their recorded inputs without querying Nix,
checks failure propagation and the plain-Nix fallback, drops PR roots when space is
low, and verifies that paths become collectable after removing the roots.
Last it runs the nightly's second attempt, with nix-fast-build and without it:
a check that fails once is built once more, alone, and the run passes; one
that fails twice, or does not evaluate, fails the run.
`checks.x86_64-linux.pr-ci` exercises the wrapper with stand-ins for Nix,
the same second attempt, retention expiry, locks that refuse links and FIFOs,
and clean Git checkouts.

The live-media guard fixture puts its mounts in a private guest mount namespace;
systemd must not race the fixture by tearing down the VM's own `/nix/store`.
Its installed/optical/RAM-media and non-root rejection cases remain. The encrypted
splash fixture checks the visible password/log views, not transient boot log text.
The Aizome login test still requires PAM unlocking and an encrypted secret
store/read round trip. libsecret 0.21.7, which Nixpkgs builds with GnuTLS,
drops leading zero bytes from its Diffie-Hellman secret, so about one Secret
Service session in 256 fails: that was the login test's intermittent failure.
`nix/libsecret-dh-padding.nix` backports GNOME's
[fix](https://github.com/GNOME/libsecret/commit/96a485819fd47c3a35b7a178909794a8ce41d2a7)
for the clients Sekka builds itself: Aizome, whose network agent keeps Wi-Fi
secrets, and the login test's `secret-tool`. Applications keep Nixpkgs'
libsecret: overriding it would compile source-built Electron, WebKitGTK and
LibreOffice on every input update, where they now come from cache.nixos.org.
Nixpkgs' 0.21.8.2, in staging since 2026-10-21, fixes them, and from 0.21.8 on
the backport returns Nixpkgs' own package. `checks.x86_64-linux.libsecret-dh`
forces short shared secrets at the GnuTLS boundary and verifies their padding,
with the original backend as a negative control. The test's other intermittent
failure left the keyring locked: XDG autostart asked the PAM-started
gnome-keyring daemon for its Secret Service alongside the session's own
services, and when one of them (Aizome's network agent, the portal) asked
first, D-Bus started a second daemon and the unlocked one later aborted
("assertion 'client' failed"). Each such failure had that extra activation,
and passing runs never did. `desktops.nix` now asks for the Secret Service in
a oneshot before `graphical-session-pre.target`, which returns once it owns
its bus name.

The NixOS test driver fails at once when QEMU exits before connecting, but
waits for the whole test timeout when QEMU neither connects nor exits. On
loaded hosts `network-dns-vm`, `tuning` and `network-vm` logged "starting vm"
and nothing more. `network-vm` hung that way on 2026-11-08 while 15 other test
VMs started within 13 seconds. `tests/vm_start.py` gives their VMs five
minutes, logs the state and wait channel of each process and thread, kills
them and starts the VM once more.

The runner's Nix client comes from Sekka's pinned Determinate input, matching
the host daemon's implementation. An upstream client cannot decode every build
status a Determinate daemon sends, and loses the original error when sibling
builds are cancelled
([incident](docs/incidents/2026-10-20-nightly-build-status-decode.md)). The
builder step prints the client version and only the daemon endpoint, version
and trust status; it does not print environment variables or configuration.
`checks.x86_64-linux.runner-protocol`
tests a cancelled sibling build through a real daemon as an untrusted user, with the upstream
client as a negative control. It does not certify an existing runner deployment.

After reviewing a runner change, rebuild and deploy its images using the steps
below while idle. For a fresh nightly attempt, dispatch `nightly.yml` on current
main after its fixes are merged; rerunning an old job uses its old workflow,
which may still publish ISOs. The current nightly intentionally updates inputs,
builds and checks, uploads the binary cache, then advances main/nightly; it does
not publish an ISO or qualify the workstation's already frozen image.

### Setting up the builder

Once, as root on the builder, from a checkout:

```sh
sudo bash scripts/runner-host-setup.sh
```

It reserves uid and gid 30500 as `sekka-runner`, lets Nix's builds open
`/dev/kvm`, has the daemon collect garbage when free space falls under 100 GiB
during a build (until 200 GiB are free), adds Sekka's binary cache and
`cache.numtide.com`, and restarts the daemon. numtide's cache serves the AI
applications from `numtide/llm-agents.nix`, which cache.nixos.org does not
have; without it the builder compiles Codex and the rest from source. Untrusted
clients can use only the daemon's caches, so these belong in its
configuration. Restarting the daemon stops builds in progress, so run the
script while no job is running. The daemon puts
`/dev/kvm` in the sandbox of builds that require `kvm`, such as the flake
check's NixOS tests, but the sandbox drops the build users' supplementary
groups, so membership of `kvm` does not help. A udev rule instead gives the
`nixbld` group read and write on the device with an ACL. The workflow's first
Nix step fails with a pointer here if a build cannot use KVM.

Then, as the maintainer, build the runner and load both images. These
commands use the system Docker daemon that owns the runner, even when the
maintainer's default Docker context is rootless:

```sh
nix build .#runner --out-link ~/sekka-runner/current
docker --host unix:///var/run/docker.sock load -i ~/sekka-runner/current/job-image.tar.gz
docker --host unix:///var/run/docker.sock load -i ~/sekka-runner/current/supervisor-image.tar.gz
for slot in 1 2; do
  name=sekka-runner-supervisor
  if [ "$slot" = 2 ]; then name=sekka-runner-2-supervisor; fi
  docker --host unix:///var/run/docker.sock run -d --name "$name" --restart unless-stopped \
    --env "SEKKA_RUNNER_SLOT=$slot" \
    --user "$(id -u):$(id -g)" --group-add "$(getent group docker | cut -d: -f3)" \
    --read-only --tmpfs /tmp --cap-drop ALL --security-opt no-new-privileges \
    -v /var/run/docker.sock:/var/run/docker.sock \
    -v /nix/store:/nix/store:ro \
    -v /var/cache/sekka-ci-git:/var/cache/sekka-ci-git \
    -v "$HOME/.config/sekka-runner:/run/secrets:ro" \
    sekka-runner-supervisor:latest
done
```

The cache parent must be writable by the maintainer (the existing host setup
script establishes that ownership). Each supervisor creates its own slot
directory; no daemon restart or change to the Nix trust configuration is
needed when upgrading a host that already has persistent CI caches.

The images refer to store paths without holding them; the out-link is the GC
root that keeps them. The supervisor waits for its token: a fine-grained
personal access token for `bitemyapp/sekka` alone, with Administration: Read
and write (which registering runners needs) and no other permission, saved as
`~/.config/sekka-runner/token` with mode 600. Replace the file when the token
expires; the supervisor reads it before each registration.

For a new host, run `sudo bash scripts/runner-host-setup.sh` first to create
the GC roots and cache parent and configure KVM, then use the commands above.

For the two-slot upgrade, existing workflows already select `sekka-builder`,
so deploying the images and supervisors enables the extra capacity directly:

1. Build the candidate `.#runner` and keep its out-link rooted. Keep the old
   runner package rooted separately for rollback; loading an image does not
   root the store paths referenced by it.
2. Load the new images, then stop and remove only the old supervisor
   (`docker --host unix:///var/run/docker.sock stop sekka-runner-supervisor`,
   followed by `docker --host unix:///var/run/docker.sock rm
   sekka-runner-supervisor`). Its separately running job is left to finish.
3. Start both supervisors with the loop above. Slot 1's supervisor waits
   for `sekka-runner-job` before refreshing its own cache or registering its
   successor. If that runner was idle when its supervisor stopped, stop only
   that idle runner so it can be replaced. Do not stop an active build.
4. Confirm both runners are online in repository Settings → Actions →
   Runners: both advertise `sekka-builder` with the same standard labels.
5. Observe two admitted builds overlap, including different workflow types
   when queued. Check host CPU, available memory and
   pressure, and compare queue time with the baseline above. Full check
   coverage and release-publication inhibition remain unchanged.

For rollback, stop both supervisors to prevent new registrations, let active
jobs finish, and stop any idle waiting runners.
Load the separately rooted old images and recreate the single old supervisor
with its former command. The old flat Git cache and shared GC roots remain
usable. Do not remove an active job's Git cache or the runner package's root.

For later image updates, load the new images, restart both supervisors, and
stop only idle waiting runners to make them pick up the new image. A
supervisor always waits for its slot's surviving active job. Logs are in
`docker --host unix:///var/run/docker.sock logs sekka-runner-supervisor` and
`docker --host unix:///var/run/docker.sock logs sekka-runner-2-supervisor`.
Git-cache refresh failures are logged and checkout fetches missing objects.

Inside the restricted job image as uid 30500, a primed, read-only Git cache
took 0.018 seconds to seed, 0.388 seconds to fetch and prepare the sparse main
gate, and 1.788 seconds to expand the full main tree (2026-11-02). New PR
objects still have to be fetched.

## Kakehashi

`apps/kakehashi/` is its own Cargo workspace of three crates. `core` holds the
drive rules, image checksums, the nightly list and downloads, and the write
itself, with one platform module each for Linux, macOS and Windows. `helper`
is `kakehashi-helper`, the only part that writes a drive. It runs with
administrator rights on Linux and Windows; on macOS it receives an authorized
device handle from Apple’s `authopen` while remaining an ordinary user process.
`app` is the window, built on GPUI through `gpui-kit` with its `gpui-fast`
feature (gpui-component's widgets, re-exported as `gpui_kit::component`), in
Sekka's Night and Day colours from `docs/brand/tokens.json`. It replaces
`scripts/flash_usb.rs`, whose drive rules it carries over; the script still
works. On Sekka, Genkan and Yukimi's Discover offer it from the application
catalog (`"source": "sekka"`), as the same store path as `packages.kakehashi`,
which `push-cache` publishes.

The window runs as the user. To write, it makes a private temporary directory
holding `plan.json` (the image, its SHA-256 and the drive as the window saw
it) and an empty progress file, then starts the helper beside its own
executable through the system's prompt: `pkexec` on Linux (the setuid wrapper
in `/run/wrappers/bin` first) and `ShellExecuteExW` with the `runas` verb on
Windows. On macOS the GUI launches the helper directly; after validating and
unmounting the selected drive, the helper runs `/usr/libexec/authopen
-stdoutpipe -o FLAGS /dev/rdiskN`. Apple’s broker requests authorization and
passes the open descriptor over a private Unix socket. It uses read/write,
exclusive and nonblocking flags, with no creation or truncation. `authopen`
rejects `O_NOFOLLOW` with `EINVAL`, so the helper rejects symlinks with
`symlink_metadata` first and checks the returned raw device identity and size
before writing. Errors preserve the broker’s diagnostic without assuming
that every failure means missing privacy permission.
Cancelling while authorization is pending kills and reaps the broker. The
helper appends one JSON object per line to the progress file, which it opens
without following links and only while it has a single name; the window stops
it by creating `PROGRESS.cancel`, which the helper checks between 8 MiB chunks.

On macOS the GUI first stages the selected image in that private temporary
directory, on a worker thread. Administrator authorization alone does not
grant macOS file-privacy access. The former AppleScript elevation path lost
the GUI’s removable-volume consent: the root helper could fail to open the
raw device with `EPERM` even after both prompts were approved. `authopen`
has Apple’s entitlement to check removable-volume consent on the responsible
application. Keeping the helper in the GUI’s process ancestry lets it use
that consent; `NSRemovableVolumesUsageDescription` explains the request.
The GUI stays unprivileged and never receives a writable device handle.
Staging uses an independent APFS clone when possible, or a cancellable copy
across filesystems, and checks its SHA-256 before requesting device access.
The plan names the staged image; the original stays where the user put it.
The worker retains the directory until the helper exits and removes it on
completion or failure. A copy across filesystems requires space for the image
on the startup volume. Tests exercise preparation and descriptor transfer
using temporary files and private sockets, including rejected/missing
descriptors, broker failure and cancellation. macOS tests also run the real
`authopen` against `/dev/null`: they reproduce the rejected flag and verify
that the production flags return a writable descriptor. No tests write to
host devices. The opt-in macOS check
`KAKEHASHI_CHECK_USB=diskN cargo test --release --locked -p kakehashi-core
inspect_authorized_usb_handle_without_writing -- --ignored --nocapture`
checks the production device-open function on an explicitly selected USB disk
and closes the handle without unmounting, writing or ejecting. It requires
macOS authorization. These checks do not validate physical USB writing.

`kakehashi_core::write::execute` compares the plan's drive with the drive as
it is now (name, size, vendor, model, serial and bus) and rejects one the
rules now exclude, unmounts it, opens it exclusively, checks again, writes in
sector-padded chunks, zeroes the last MiB, syncs, drops the page cache where
it can, reads everything back against the image, checks the zeroed tail and
ejects. Windows locks and dismounts each volume on the disk, deletes the drive
layout, and writes with unbuffered, write-through I/O from sector-aligned
buffers. On Linux the helper finds `lsblk`, `umount` and `udisksctl` through
`KAKEHASHI_TOOL_PATH`, set when the Nix package is built, because `pkexec`
resets `PATH`.

macOS flushes the raw drive with `DKIOCSYNCHRONIZECACHE` before read-back
verification. Rust's `File::sync_all` uses `F_FULLFSYNC`, a filesystem operation
that raw disks reject with `ENOTTY` even after all image bytes were written.
Device flush failures remain fatal and include the failed stage; they are not
ignored or replaced with a plain `fsync`. Linux and Windows retain their
existing `File::sync_all` behavior. The opt-in
`flush_authorized_usb_without_writing` test uses `KAKEHASHI_CHECK_USB` like the
handle check above: it reproduces `ENOTTY` and flushes the existing device cache
through the production code, without writing bytes, unmounting or ejecting.

Nightly downloads read `builds.json` from `downloads.sekka.computer/nightly`,
resume a `.part` file, hash while downloading, and leave a `.sha256` file
beside the ISO so a later choice of the same file is checked
too. TLS is rustls on Linux and the system's own (`native-tls`) on macOS and
Windows.

Nightly downloads probe byte-range support, then start two concurrent requests.
They measure aggregate throughput over three-second windows, with one second
of settling after each increase, trying 4 and 8 connections before accepting a
plateau. They continue doubling up to 32 while throughput improves by at least
10%; two flat windows return to the best measured connection count. Completed
16 MiB ranges are appended and hashed in order. The outstanding window bounds
image buffers to 512 MiB, and only a contiguous prefix ever reaches `.part`,
including after cancellation or a worker failure. Existing partial downloads
remain compatible. Every range must match the requested offset, length and
complete object size; the final SHA-256 still gates the rename to `.iso`.
A failed, malformed or ignored initial range probe is retried twice with
cancellable backoff before a full response selects sequential downloading.
During sequential downloading, range support is checked again after each
30 seconds of transfer. A validated partial response switches back to parallel
requests at the exact committed offset, retaining the file and hash state;
an unsuccessful recheck leaves the sequential response in use. Each probe has
a five-second deadline. Unexpected probe statuses and fallback/recovery
decisions are logged, with selected response headers including Cloudflare's
cache status and Ray ID, so an ignored range can be investigated afterwards.
URLs, cookies and arbitrary headers are not logged.
Failed or invalid data ranges are retried twice with cancellable backoff,
without committing their bytes or making progress jump backwards. These
requests have a 30-second deadline, which also bounds waiting for a stalled
connection when stopping. `KAKEHASHI_DOWNLOAD_TRACE=1` additionally logs
successful probes and concurrency changes for profiling; it does not change
download behavior. The local HTTP fixtures test out-of-order arrivals,
cancellation/resume, corrupt and malformed responses, transient probe failures,
sequential fallback and recovery, and the controller's growth/backoff limits.

```sh
nix build .#kakehashi
nix develop .#kakehashi -c cargo test --locked --manifest-path apps/kakehashi/Cargo.toml
nix build .#checks.x86_64-linux.kakehashi-vm
```

`checks.kakehashi-vm` hot-plugs a 256 MiB virtual USB stick into a disposable
NixOS VM. It checks the helper refuses the VM's own disk and a stick whose
serial number differs from the plan's. Then an ordinary user starts the helper
through `pkexec` as the window does, with a polkit rule in place of a
password: once with the cancel file already present, which must leave the
stick unchanged, and once to write a random image, after which the stick's
bytes are compared from outside the VM and its last MiB must be clear. It
doesn't drive the window itself. NixOS 26.11 installs the setuid `pkexec`
wrapper only when `security.polkit.enablePkexecWrapper` is set, as Sekka's
modules do. Never point the helper at a host drive to test it.

`.github/workflows/kakehashi.yml` tests and builds on GitHub's hosted Linux,
macOS (Apple silicon) and Windows runners when `apps/kakehashi` changes, and
keeps a tarball, an ad-hoc-signed `Kakehashi.app` zip and a zip of the two
executables as artifacts. Nothing is signed with a developer identity or
published yet. The macOS and Windows platform code has been built there but
has not yet written a physical drive.

## Website

`site/` is a separate Cargo workspace whose program writes sekka.computer:
static HTML and CSS, with two scripts for browsers, built from `docs/brand/tokens.json`,
the brand SVGs, and screenshots copied byte for byte. Each caption repeats the
provenance recorded in `docs/screenshots.md`. The design page's contrast
ratios are computed from the tokens when the site is built. Kanji are outlined
from Noto Serif CJK JP, so no CJK webfont ships; JetBrains Mono and Atkinson
Hyperlegible Next are served from the site with their OFL texts. Every page
states the revision it was built from (a dirty tree says so).

Pages open in Night whatever the visitor's colour-scheme preference, and in
High contrast when they ask for more contrast. The switch in the bar turns
Day on. It is a checkbox, so it works without script on the page it is on;
`site/theme.js`, loaded in each page's head so a remembered Day is drawn
from the start, keeps the choice in `localStorage` (`sekka-theme`) and sets
`data-theme` on the root element, which the stylesheet reads as it reads the
checkbox. The other script plays the home page's video, and the content
security policy allows scripts from the site alone.

The bar keeps every page in reach at every width. As it narrows, the clock
loses its label and then goes, and Discord and the switch keep only their
icons. At phone widths the workspaces drop down from the current one, a
`details` element, so the menu needs no script either. The Discord button
draws Discord's mark from the Simple Icons path (CC0) inline, so it fetches
nothing.

The home page's video, Sekka and Aizome in 70 seconds, is drawn by the
visitor's browser rather than streamed. Its own program, the fframes video in
[sekka-aizome-hype](https://github.com/bitemyapp/sekka-aizome-hype), is built
for Wasm and writes each frame as SVG; `site/video.js` puts the frame that
the soundtrack's clock says is due on the page (Web Audio's
`getOutputTimestamp`, so the picture keeps to the sound as heard). Its fonts
are inside the program, and the script gives the browser the same files, so
the text has the widths the frames were laid out with; they are registered
as `hype-<family>` so they can't stand in for the site's own JetBrains Mono.
Its four screenshots are `desktop/aizome/docs/screenshots/{01-desktop-night,03-palette,07-day,13-full-effects}.png`,
made WebP at their own size when the site is built (`nix/site.nix`). Until it
plays, the page shows its frame 1284 (`docs/images/sekka/hype-video.png`,
rendered by its `frame` command). Nothing of it is fetched until the page has
loaded and the browser is idle, or the pointer comes over it; with Save Data
on, until Play. It never plays by itself. Without script, or where it can't
be drawn, the still and a link to the video on YouTube stand in its place.
The content security policy allows `wasm-unsafe-eval`, so the site's scripts
may compile Wasm, and `connect-src 'self'`, so they may fetch it and the
soundtrack.

`site/video/` holds what the program's `web/build.sh` writes, copied as
built from its `web/dist/`: `hype.wasm` and `hype.js`, its JS glue with the
fonts each family falls back to (worked out from every frame's text), and the
soundtrack at the video's gain as Opus (`score.webm`) and AAC (`score.m4a`,
for browsers that can't decode Opus). `OFL.txt` is the fonts' copyright
notices and licence, linked from `/fonts/`. To change the video, run
`web/build.sh` there and copy `web/dist/` over `site/video/`.

The stylesheet, images, logos, fonts and licence texts are published under
names that include a hash of their bytes (`images/yukimi.<hash>.png`), and
`_headers` lets browsers and Cloudflare keep exactly those files for a year.
Pages keep Pages' default and are revalidated on every visit, so a changed
file arrives under a new URL and a deployment needs no cache purge. The build
fails if a page or the stylesheet links to a file it didn't write.

The one piece of server-side code is the download worker,
`site/download-worker`, a Cargo workspace of its own in Rust. Pages runs it
for `/download/` alone (`_routes.json`); every other page is a plain static
file. It fetches the static page, puts the list of nightly builds in its place
for them, and gives the response the headers `_headers` gives static files,
which Pages leaves off a worker's responses. The list comes from
`builds.json`, which the worker keeps in the data centre's cache (the Cache
API) for `BUILDS_TTL` seconds (`site/src/shared.rs`, which the generator and
the worker share), the news that there is no list yet included. The page's
`x-builds-cache` header is `HIT` when the cache answered and `MISS` when R2 was
asked. A `fetch` with Cloudflare's `cacheTtl` and `cacheEverything` options
did not cache the list: its `cf-cache-status` was `DYNAMIC` on every request. Before the
first nightly the page says there is none; if the list cannot be had, it
keeps its fallback, a link to `builds.json`. The rendering is plain Rust,
tested natively when the site is built; only the request handler is built for
Wasm.

`nix/site.nix` builds the worker with workers-rs' `worker-build` 0.8.5, the
version that pairs with the `worker` crate, and gives it Nixpkgs' wasm-bindgen
(exactly the version in the worker's `Cargo.lock`, 0.2.127) and esbuild rather
than letting it download its own. Two settings matter. `wasm-opt` is off:
`worker-build` runs it with `--all-features`, and Binaryen then uses Wasm
features Cloudflare's runtime refuses. And `pages-shim.js` replaces
`worker-build`'s loader: Pages' advanced mode calls `fetch` on a plain object,
where `worker-build` exports an entrypoint class. The result is
`_worker.js/index.js` and `_worker.js/index.wasm` in the site.

```sh
nix build .#site --out-link result-site
nix run --inputs-from . nixpkgs#static-web-server -- --port 8787 --root result-site --page404 result-site/404.html
```

A static server shows the download page's fallback. To run the worker as
Pages does, in Cloudflare's runtime, with any local server standing in for
downloads.sekka.computer (it needs no Cloudflare account):

```sh
cp -rL result-site /tmp/site && chmod -R u+w /tmp/site
nix run --inputs-from . nixpkgs#wrangler -- pages dev /tmp/site --port 8788 \
  --binding NIGHTLY_URL=http://127.0.0.1:8799/nightly
```

The site is the Cloudflare Pages project `sekka` (`sekka-esx.pages.dev`), with
the `sekka.computer` apex as its custom domain. The sites workflow publishes
it from `main` whenever its sources change ([Publishing the
websites](#publishing-the-websites)). To publish by hand, build from a clean
commit that is on GitHub's `main` (the pages link the revision they were
built from), then deploy with Wrangler, logged in once with `wrangler login`:

```sh
nix run --inputs-from . nixpkgs#wrangler -- pages deploy result-site --project-name sekka --branch main --no-bundle
```

`--no-bundle` uploads `_worker.js/` as it was built, with `index.wasm` as a
compiled Wasm module. Without it, Wrangler (4.148) bundles the worker again
with esbuild, which has no loader for `.wasm`, and the deploy fails.
Only Wrangler uploads the worker's Wasm as a module. The dashboard's upload
publishes `_worker.js/` as plain files, and the download page then shows its
fallback. Pages applies `_headers` (the content security policy) to static
files and serves `404.html`. The pages promise no cookies or analytics, and
no scripts but their own, so leave off the Cloudflare features that add
them:
Web Analytics, Rocket Loader, Email Address Obfuscation and Bot Fight Mode.

Everything the site claims comes from this repository's READMEs and docs.
When a limitation, test or feature changes, change `site/src/pages.rs` with
it.

### Writing a blog post

From the repository root, start a draft and the local site.

```sh
cat > site/posts/my-first-post.md <<'EOF'
+++
title = "My first post"
date = 2026-11-30
description = "One sentence for the blog index."
draft = true
+++

Write the post here.
EOF
nix run .#site-preview
```

Open your post at `http://127.0.0.1:8787/blog/my-first-post/` and edit the
Markdown file in your usual editor. Each save rebuilds the site and reloads
the open page. New posts appear in the [local blog index](http://127.0.0.1:8787/blog/)
as soon as you save them, even before you add them to Git. If a save contains
invalid metadata, the terminal shows the error and the browser keeps the
last successful build. Ctrl+C stops the preview. To use another port, run
`PORT=8788 nix run .#site-preview`.

The filename sets the URL. For example, `my-first-post.md` becomes
`/blog/my-first-post/`. Use lowercase letters, digits and hyphens.
At the top of the file, enclose the TOML metadata between two `+++` lines.
Set `title`, `date` (an unquoted date such as `2026-11-30`) and
`description`. The description appears with the title on the newest-first
blog index. You can also set
`author = "Your name"` and `tags = ["Aizome", "Keyboard"]`.
Write the body below the second `+++` using GitHub-flavored Markdown.
Start sections with `##`. The template supplies the page heading from the
title.

Keep `draft = true` to show the post only in local preview. To publish it,
remove that line or set it to `false`, add the file to Git, and open a PR.
The existing website workflow publishes the post when the PR merges to
`main`.

### aizome.computer

`aizome-site/` is another Cargo workspace, whose program writes
aizome.computer, Aizome's own site: the desktop, every app, the keys, the
design and how to install it, with links back to sekka.computer in its menu
bar, its footer and every "Get it with Sekka". It is built as
sekka.computer is: static HTML and CSS, one theme script under the same
content security policy, no cookies or analytics, hashed asset names with
`_headers`, the revision in every page, and a build that fails on a dangling
link or in-page anchor. It is dressed as Aizome rather than Tatami: the
header is Aizome's menu bar, each section is a window whose Haiku tab is its
heading, the focused one amber, and pages open in Night, take Day from the
bar's switch (`aizome-theme` in `localStorage`) and High Contrast when the
visitor asks for more contrast. Its menu bar narrows as sekka.computer's
bar does, with sekka.computer shortened to Sekka, and at phone widths its
menus drop down from the current one.

Its colours and metrics come from Aizome's theme crate,
`desktop/aizome/crates/aizome-theme/src/lib.rs`, read when the site is
built: the `NIGHT`, `DAY` and `HIGH_CONTRAST` palettes, the mark's colours,
the dye ramp, the focus colours, and the doc comments of the palette's
fields and of `metrics` for the design page. The build fails if a colour the
stylesheet uses has gone, or if a pair of colours the site sets text in
falls short of its ratio (`PAIRS` in `aizome-site/src/theme.rs`). Kanji are
outlined from Noto Serif CJK JP and the key glyphs (❖ ⇧ ⌥ ⌃ and the arrows)
from Noto Sans Symbols 2, Noto Sans Symbols and Noto Sans Math, so no CJK or
symbol font ships. Archivo, the file Aizome's session installs
(`desktop/aizome/nix/fonts.nix`), is served compressed as WOFF2, and IBM
Plex Mono as IBM's own WOFF2, each with its OFL text. Page sources write a
shortcut as `⟦⌃ ❖ ↑⟧` and kanji as `⟪藍染⟫`; the generator draws keycaps,
modifiers in Aizome's order and each named for screen readers, and
outlines.

Screenshots are copied byte for byte from `docs/images/sekka`,
`desktop/aizome/docs/screenshots`, `desktop/aizome/docs/images` and
`docs/test-results`, linked to the originals and never scaled up. `IMAGES`
in `aizome-site/src/main.rs` lists them, and each caption repeats the
provenance their docs record. `nix/aizome-site.nix` takes only those files,
the app icons and the theme crate's source. Everything the site claims
comes from Aizome's READMEs and docs, which `aizome-site/src/pages.rs` and
`apps.rs` name; change them when what they describe changes.

The Performance page (`aizome-site/src/performance.rs`) repeats figures from
[docs/performance](docs/performance/README.md), whose records and harnesses
(`tests/performance/`) say how each was measured; its bar charts are SVG
drawn when the site is built (`aizome-site/src/chart.rs`), coloured by the
theme's classes, each with a table of the same numbers. When a record is
measured again, change the page with it.

```sh
nix build .#aizome-site --out-link result-aizome-site
nix run --inputs-from . nixpkgs#static-web-server -- --port 8790 --root result-aizome-site --page404 result-aizome-site/404.html
```

`cargo test` in `aizome-site/` runs the generator's tests, which the Nix
build runs too.

The site is the Cloudflare Pages project `aizome` (`aizome-blz.pages.dev`),
with the `aizome.computer` apex as its custom domain. It has no worker. To publish by
hand, from a clean commit on GitHub's `main`:

```sh
nix run --inputs-from . nixpkgs#wrangler -- pages deploy result-aizome-site --project-name aizome --branch main
```

As for sekka.computer, leave off Web Analytics, Rocket Loader, Email
Address Obfuscation and Bot Fight Mode.

### Publishing the websites

`.github/workflows/sites.yml` publishes both sites from `main`, on the
sandboxed builder as the cache workflow runs. It starts on a push to `main`
that touches either site's sources, and on dispatch from `main`. Each site
is a job of its own. A push publishes a site only when its sources changed
since the revision its live pages name: the job reads the commit linked in
the home page's bar and compares. So a run GitHub cancelled while another
was waiting still goes out with the next one, and a failed deploy is tried
again by the next run. If the site names no commit of this repository, or
can't be reached, the job publishes. A dispatch publishes both, for
instance after a Nixpkgs update changed a font, since `flake.lock` doesn't
start the workflow.

Each job checks that its checkout is a clean commit on `main`, builds
`.#site` or `.#aizome-site`, checks that its pages name that commit, and
deploys with Wrangler as above: `sekka` with `--no-bundle`, `aizome`
without. Each job lists its site's sources (`sources` in the matrix), and
the workflow's `paths` lists them all; when a site's Nix file takes another
file, add it to both. Without the repository secrets
`CLOUDFLARE_API_TOKEN` and `CLOUDFLARE_ACCOUNT_ID` the jobs still build and
check the sites, then say in a notice that nothing was deployed.

The one-time setup, in Cloudflare and GitHub:

1. Create aizome.computer's Pages project, a Direct Upload project named
   `aizome` with `main` as its production branch:
   `nix run --inputs-from . nixpkgs#wrangler -- pages project create aizome --production-branch main`
   (after `wrangler login`).
2. In that project's Custom domains, add the apex `aizome.computer` and let
   Cloudflare create its DNS record in the zone.
3. Create an API token (My Profile › API Tokens › Create Token › Create
   Custom Token) with the permission Account › Cloudflare Pages › Edit, for
   this account alone.
4. In GitHub, under Settings › Secrets and variables › Actions, add the
   repository secrets `CLOUDFLARE_API_TOKEN` (the token) and
   `CLOUDFLARE_ACCOUNT_ID` (the ID on the account's Workers & Pages
   overview).
5. Run the workflow from `main` once (Actions › Publish sekka.computer and
   aizome.computer › Run workflow) to publish both.

## Screenshots and attribution

The crest, lockups, family icons and colour tokens are in `docs/brand`, with
their usage rules in its README. `docs/brand/generate.py` draws every SVG, with
text outlined from JetBrains Mono and Noto Serif CJK taken from the root
flake's Nixpkgs; change the script and regenerate rather than editing the SVGs.
Nothing in the desktop, installer or image uses them yet.

Wallpapers retain their original published resolution and aspect ratio; desktop
fill/zoom modes handle cropping for each display. Preserve the downloaded bytes
and record their URL, dimensions and SHA-256 in
`desktop/tatami/wallpapers/wallpapers.json`. See the [wallpaper documentation](desktop/tatami/wallpapers/README.md)
and run `nix build .#checks.x86_64-linux.wallpapers` after changing the collection.
`nix build .#checks.x86_64-linux.tatami-background` exercises Tatami's saved
appearance settings, per-output inheritance, renderer arguments and menu commands
using isolated state, without changing the host desktop. Image selection decodes
the complete file with GdkPixbuf before any saved-state or renderer change; the
packaged loader set matches swaybg, including SVG, WebP and JPEG XL. The CLI check
uses real image data and proves malformed, truncated, unreadable and missing
files preserve the previous settings, symlink and renderer invocation count.
`nix build .#checks.x86_64-linux.background-validation-vm` exercises the normal
Walker menus in a disposable Tatami VM: invalid global and display-specific
images show an error without changing the rendered wallpaper or service PID,
then a valid image replaces it. This component check does not qualify an ISO.

Keep original full-resolution PNGs and record how they were captured in `docs/screenshots.md`. Use real app captures, not generated mockups. Mark previews or historical images accurately. Preserve the original component licenses, SPDX declarations, artwork credits, and `docs/imports.json` provenance.

`nix build .#screenshots --out-link result-screenshots` captures Genkan's debug
preview and Yukimi in a disposable NixOS VM. This is a development output and
is not included in the ISO or the normal component checks.

`nix build .#yukimi-discover --out-link result-yukimi-discover` runs Yukimi's
Discover the same way, on a Tatami VM with Genkan's application catalog and
unfree software allowed. Yukimi makes its package list from the VM's Nixpkgs,
searches for `steam`, opens the package's details and asks to install Steam
for everyone. It cancels both the confirmation and the real Polkit prompt,
checking that neither changes the configuration. The same check covers the
application launcher, single-instance page requests, clipboard commands,
fractional scaling and a smaller display. Tesseract reads the full captures
and locates clickable labels. Captures are component-test evidence; record
that provenance if using one in the gallery.
