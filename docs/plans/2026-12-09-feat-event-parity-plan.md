# Plan: event parity through a light orchestrator

**Date**: 2026-12-09
**Status**: Proposed. No unit has started.
**Evidence**: `~/.claude/projects/-Users-tristantimblin-repos-sonos-sdk/parity/`
- `results.json`: the audit. 172 evented variables across 15 services, one report per service cluster, plus a completeness critique.
- `captures/`: the first NOTIFY from every service on all 8 speakers.
- `capture.py`, `sleepprobe/`: reusable probes.

## Goal

The SDK should surface every state variable a Sonos speaker sends in events. What it costs a user depends on the variable's value:

- **Typed (high or medium value, 44 variables):** a property with a real type, a `PropertyChange` variant, a handle, a fetch where one exists, and polling-path support.
- **Diagnostic (low value or none, 106 variables, plus anything new):** one generic, opt-in raw stream of `(service, variable, value)`. No per-variable API.
- **`sonos watch --diagnostics`** prints that stream next to the typed lines.

The work lands as many small PRs, one unit each. A light orchestrator schedules the units and learns as it goes.

## The orchestrator

It is deliberately light. The state lives in two files. The work is done by agents. The main session replans between waves.

**State**, in `~/.claude/projects/-Users-tristantimblin-repos-sonos-sdk/parity/`:
- `ledger.json`: every unit, with these fields:
  - `id`, `title`, `scope`
  - `deps`: the unit ids it waits for
  - `hotspots`: files it is expected to touch
  - `status`: `todo`, `active`, `pr_open`, `merged`, `blocked` or `dropped`
  - `pr`, `notes`
- `learnings.md`: facts later units need, appended by each unit. Examples: "a DeviceProperties NOTIFY can name no variable: fetch", "group id prefix is not the coordinator".

**One wave:**
1. **Pick.** Take up to 3 `todo` units whose deps are merged and whose hotspots don't overlap.
2. **Implement.** Each unit gets one agent in its own worktree, branched from fresh `origin/main`. The agent:
   1. reads its unit, `learnings.md`, the variable's entries in `results.json`, the crate SPECs and STATUS.md;
   2. live-verifies the variable with the probes, following the safety rules below, using the callback port `3600 + unit index`;
   3. implements across the layers it needs;
   4. writes tests and proves each one by reverting the fix and watching it fail;
   5. updates the SPEC, STATUS.md, README and website pages it affects;
   6. runs the CI set: `cargo test --workspace --features sonos-sdk/test-support --locked`, clippy, fmt and `cargo semver-checks`;
   7. opens a PR.

   It returns `{pr, learnings, new_units, invalidated_assumptions, risk}`.
3. **Review.** A fresh agent reviews the PR diff without seeing the implementer's reasoning. The implementer fixes what the reviewer confirms.
4. **Merge.** Once CI is green and the review is clean, the PR is squash-merged (see "Decision needed"). Before its own merge, each unit rebases on the PRs merged ahead of it in the wave.
5. **Replan** (the main session, not an agent):
   - fold `learnings` into `learnings.md`;
   - add, split or drop units from `new_units` and `invalidated_assumptions`;
   - re-order by what was learned.

   Then start the next wave.

Each wave is a short `Workflow` run (implement, then review, then fix). The main session drives the loop with `/loop`, so it can stop, adapt, or ask between waves. A unit that fails twice goes to `blocked` with a note, and the loop carries on.

**Releases.** release-plz accumulates changes. A release is cut at each milestone (M1–M5). Before a release, sonos-cli is upgraded against the local SDK and its tests are run; this is a rule. sonos-cli units then pick the release up.

**Safety rules for live probes** (every unit):
- Change only Basement or Office / Roam. Never touch the Bedroom group's grouping.
- Never set a volume above 50.
- Restore every value and read it back.
- Don't start audio, reboot, rename, reset or change account settings.
- Anything created (an alarm, a queue item) is made inert and deleted. Never add a duplicate of a URI already in the queue: it corrupts that item's metadata until removed (learned in the audit).

## Units

Each unit ends in one PR. The repo is sonos-sdk unless marked `[cli]`.

### M0: Foundations (these unblock everything else)
- **F1. Room to grow.** Mark the public state and value types that gain fields `#[non_exhaustive]`, and add constructors where struct literals were the only way to build them:
  - `AVTransportState`, `RenderingControlState`, `CurrentTrack`, `Position`.

  This is one deliberate breaking change for 0.15, so every later unit is additive. sonos-cli's watch tests build `CurrentTrack` with a struct literal; the unit fixes that too.
- **F2. Refresh on change.** Generalize `position_refresh.rs` into a keyed "fetch this when that counter or notify changes" worker. Position moves onto it unchanged. A1, D2 and C1–C4 use it.
- **F3. Diagnostic stream.** Unmodelled LastChange and property variables become an opt-in raw `ChangeEvent`, e.g. `PropertyChange::Diagnostic { service, variable, value }` gated by `watch_diagnostics()`. It is off by default, so nothing is decoded for nobody. Only services already subscribed are covered until their service unit lands.
- **W1. `[cli]` `sonos watch --diagnostics`** prints the raw stream as `name  service.Variable  value`, and as `type: "diagnostic"` in JSON. Depends on F3 being released.

### M1: AVTransport (already subscribed)
- **A1. Evented sleep timer.** Decode `SleepTimerGeneration`. Counter `0` means off, with no fetch; any other change fetches `GetRemainingSleepTimerDuration`. Coordinator only, and repeats are ignored. Expiry sends no event; document that. Uses F2.
- **A2. `transport_actions`**: which buttons the source allows. Confirmed live to change with play mode and track.
- **A3. `valid_play_modes`.** Also make `set_play_mode` fail when the mode isn't valid, instead of the Roam's silent no-op.
- **A4. `media_source`**: `AVTransportURI` and its metadata, plus `PlaybackSource`.
- **A5. `next_track`.**
- **A6. `queue_position`**: `CurrentTrack` and `NumberOfTracks`. Only meaningful when the source is the queue.
- **A7. Evented track duration.** It is decoded today and then dropped (`decoder.rs:381`).
- **A8. `transport_status`.**
- **A9. `alarm_running` / `snoozed`.** Hard to verify live; document that.
- **A10. Polling-path parity.**
  - Polling reads the next track URI from `NextAVTransportURI` and stores the sentinel `RelCount = 2147483647`; the event path does neither.
  - The Roam's track title is a single space (`" "`) and should read as `None`.

### M2: RenderingControl and ZoneGroupTopology (already subscribed)
- **R1. `balance`** from `Volume` LF/RF. Today it is fed by a `<Balance>` element that no device sends.
- **R2. `output_fixed`.**
- **R3. `height_channel_level`.**
- **R4. Trueplay.** Reconcile `SonarEnabled` with ZGT `RoomCalibrationState`, and settle on one property. The audit had three conflicting proposals.
- **R5. Speech enhancement.** Fold in `SpeechEnhanceEnabled`, and fix `DialogLevel` levels 2–4 reading as off. No device here reports levels.
- **T1. `battery`** from ZGT `MoreInfo` (`BattPct`, `BattChg`, `BattTmp`). The key must be `BattPct`: the Connect:Amp's `MoreInfo` is `TargetRoomName:…`.
- **T2. Live speaker name.** Today `Speaker.name` never updates after a rename.
- **T3. Group `name`** from `ZoneGroupName`. Only the coordinator reports it.
- **T4. `software_version`.**
- **T5. Available update**, at system scope.
- **T6. Satellite `BootSeq`.** First establish whether the SDK holds any registration on a satellite; if it doesn't, drop the unit.
- **T7. Audit `GroupId` assumptions.** A group id's prefix is not its coordinator. Fix any code that assumes it is.

### M3: Small new services
- **D1. DeviceProperties plumbing** (api, events and state), with the household-wide `SettingsReplicationState` noise filtered out.
- **D2. `status_light`, `button_lock`.** A NOTIFY names no variable, so these are fetched on notify (F2).
- **D3. `mic_enabled`.**
- **D4. `stereo_pair`** from `ChannelMapSet`. No pair exists here to verify against; build from the svrooij docs and a fixture.
- **H1. HTControl**: `tv_connected` (TOSLink), plus IR repeater and LED feedback.
- **I1. AudioIn**: `line_in_connected`, `line_in_level`. `Playing` is listed as evented but never sent; leave it out.

### M4: Collections (counter, then fetch the list)
- **C1. Alarms** (AlarmClock `AlarmListVersion` → `ListAlarms`), at system scope.
- **C2. Queue** (Queue `UpdateID` → `Browse Q:0`), at group scope. Ownership inside a group is unverified; verify it first.
- **C3. Favorites** (ContentDirectory `FavoritesUpdateID` → `Browse FV:2`). This unit adds the ContentDirectory plumbing.
- **C4. Playlists** (`SavedQueuesUpdateID` → `Browse SQ:`).

### M5: Close out
- **X1. Skip table.** Every variable left diagnostic-only gets a row in STATUS.md with its reason. STATUS.md must agree with `service_status.py --all`.
- **W2. `[cli]` watch** shows every new typed property with no flag (still "flags narrow, never reveal"; `--diagnostics` is the exception the user asked for). Add `-p` keys and render rules. One PR per SDK milestone release.

## Order and parallelism

M0 runs first: F1, then F2 and F3 in parallel, then W1 after the release. Within M1–M4, units run up to 3 at a time. Units that add a `PropertyChange` variant all touch `decoder.rs`, `lib.rs` exports and `speaker.rs` fields, so expect small, mechanical rebases. The hotspot check keeps two units off the same function at once.

## Decisions

- **Merge policy (decided 2026-12-09):** the orchestrator squash-merges each PR itself once CI is green and the independent review finds nothing outstanding.
- **Parallelism:** up to 3 units per wave.
