---
description: "Announce every launcher rebuild and print one wait line when a second command waits on the lock, instead of a silent multi-minute click."
scope: task-viewer
created: 2026-11-26T13:14:16Z
updated: 2026-11-28T16:24:20Z
status: implemented
reported-by: "Andreas Hoffmann"
implemented-by: Andreas Hoffmann
design-extended: false
---

# Show rebuild progress and lock waits

## Goal

Every launcher build prints and notifies that it is building, not only the first run. A command that waits for another launcher command prints one line naming the holder's PID and sends one notification on that first wait, and neither the line nor the notification repeats for the rest of that process, however many further waits it enters.

## Context

`build_binary` in `scripts/task-viewer.sh` announces only when the binary is missing:

```bash
if [ ! -x "$BINARY" ]; then
    echo "Building task-viewer..."
    notify "task-viewer" "Building release binary (first run)…"
fi
if ! cargo build --release --locked -p task-viewer >"$BUILD_LOG" 2>&1; then
```

Every later rebuild after a source change sends cargo's output to `$BUILD_LOG` and shows nothing. The whole command, build included, runs under `acquire_lock`, whose live-holder branch sleeps and retries with no message, so a second Dock click or `make status` appears to hang for the build's duration.

An icon click has no terminal attached: the macOS bundle execs the launcher directly and the Linux desktop entry sets `Terminal=false`, so a printed line alone reaches nobody on that path. The first wait therefore also notifies, through the same helper the build announcement uses.

Three documents carry the launcher's behaviour and are edited by sibling tasks as well. The launcher paragraph in `FEATURES.md` and the launcher state paragraph in `README.md` are both written by [task-viewer_launcher-relative-state-dir.md](archive/task-viewer_launcher-relative-state-dir.md), the `FEATURES.md` paragraph plus a planned status line-set assertion in `task-viewer/src/launcher_tests.rs` are written by [task-viewer_guardrail-status-and-radar-claims.md](archive/task-viewer_guardrail-status-and-radar-claims.md), and the `FEATURES.md` launcher bullet, the `README.md` launcher sentence, and the `TESTING.md` launcher process-safety bullet are also written by [task-viewer_launcher-moved-checkout-ownership.md](archive/task-viewer_launcher-moved-checkout-ownership.md); whichever lands later rebases its sentence onto the others. The launcher process-safety bullet in `TESTING.md` is the coverage ledger the launcher test suites extend.

## Approach

1. Print and notify `Building task-viewer…` before every `cargo build`, not only when the binary is missing. Keep the build log redirect.
2. In `acquire_lock`, print one line and send one notification the first time it waits on a live holder, naming the holder's PID and that another task-viewer command is running. Stay silent on every later retry, and keep the once-flag at file scope beside `LOCK_HELD` rather than in a `local`: `require_lock_ownership` re-enters `acquire_lock` after a lost lock, and a local flag would let the line print a second time.
3. Keep the failed-build message and the existing bounded lock failure unchanged.
4. Add the tests in the suite each case belongs to. Put the live-holder wait-line case in `task-viewer/src/launcher_tests.rs` beside `launcher_lock_waits_when_the_live_read_is_empty`, modelled on `EMPTY_LIVE_PS_DRIVER`, whose `notify() { :; }` becomes a stub that appends `"$*"` to a log file so the notification count is read from that log. Stage both wait episodes in the driver's main shell: `$$` is unchanged inside a background subshell, so an episode staged there writes this shell's PID and the once-flag it sets is invisible to the main shell. Run the first `acquire_lock` in the main shell against a live holder and release that holder, so the acquire succeeds and the once-flag is set in the main shell; then write a second live holder's PID and command line into `$LOCK_DIR/pid` and `$LOCK_DIR/cmd` and call `require_lock_ownership`, which sees a foreign PID and re-enters `acquire_lock` against that second holder. Assert one line naming the first holder's PID, one logged notification, and no second line or notification across the re-entered episode. Put the slow-build second-run case in `scripts/tests/launcher-build-truth.sh`, whose `make_root` stages a prebuilt binary and whose case adds its own cargo stub. The shared notify stub logs only the bare tool name, and `case_missing_cargo_fails` matches that whole line with `grep -qx "$tool"`, so the new case overwrites the `osascript` and `notify-send` stubs under its own `make_root` root to log `"${0##*/} $*"` and leaves `make_root` and `case_missing_cargo_fails` untouched; then assert the building message and the build notification from that case's `NOTIFY_CALL_LOG`. Add a failing-cargo case to the same suite that asserts `Build failed. Check $BUILD_LOG` and that no server starts. Scope the suite's `status` guard comment in the same edit: rewrite the comment above `case_status_raises_no_notification` in `scripts/tests/launcher-build-truth.sh` in place to read `An uncontended status run reaches no notification; a contended run takes the wait-line notification from acquire_lock, which runs before the command case.`, and leave that case's empty-log assertion as the uncontended proof.
5. Record the messages by rewriting the launcher paragraph in `FEATURES.md` and the launcher state paragraph in `README.md` in place, and extending the `TESTING.md` bullet led by `Launcher process safety:` with the new cases. Rewrite the `TESTING.md` sentence "a `status` run invokes neither stub" in place to scope the claim to an uncontended run and name the contended wait as the exception; that sentence sits in the bullet led by `make test` runs `cargo test`, not in the launcher process-safety bullet. State that a contended `status` prints the wait line before its own output, so the status line-set wording and assertion planned by `task-viewer_guardrail-status-and-radar-claims.md` account for it.

**Decision:** The first wait notifies as well as prints, mirroring the build announcement, so a contended icon click is not silent. The notification fires on the same once-per-process flag as the line, as Approach item 2 states, so a later wait episode in the same process stays silent.

**Out of scope:** streaming cargo's full output to the terminal, and changing the lock protocol.

## Acceptance

- A rebuild after a source change prints and notifies that it is building, asserted by the slow-build case in `scripts/tests/launcher-build-truth.sh` through the `NOTIFY_CALL_LOG` stubs.
- A second launcher command waiting on a live holder prints one line naming the holder's PID and sends one notification, and a second wait episode prints and notifies no second time; the case sits in `task-viewer/src/launcher_tests.rs`, stages the second episode by overwriting `$LOCK_DIR/pid` and `$LOCK_DIR/cmd` with a second live holder's PID inside the shell that ran the first `acquire_lock` and then calling `require_lock_ownership`, and reads the line counts from the driver's stdout and the notification counts from the case's notification log.
- A failing cargo build with the binary present reports `Build failed. Check ` followed by the resolved build-log path and starts no server, asserted by the failing-cargo case in `scripts/tests/launcher-build-truth.sh`.
- `FEATURES.md`'s launcher paragraph, `README.md`'s launcher state paragraph, and `TESTING.md`'s launcher process-safety bullet each state the build announcement and the single wait line, the contended `status` line is described ahead of the status output, `TESTING.md`'s sentence "a `status` run invokes neither stub" and the comment above `case_status_raises_no_notification` in `scripts/tests/launcher-build-truth.sh` each scope the no-notification claim to an uncontended run and name the contended wait as the exception, with no absolute no-notification claim left in either passage, and a grep for the first-run-only build wording in `scripts/task-viewer.sh` returns nothing.
- `make test` passes.
