//! Launcher tests: drive `scripts/task-viewer.sh` through a bash subprocess.
#![cfg(test)]

use crate::test_support::unique_temp_dir;
use std::fs;
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

/// The git variables a test process may inherit; the launcher probes must not
/// see them, so every run clears them explicitly.
const GIT_ENV: [&str; 6] = [
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_COMMON_DIR",
    "GIT_OBJECT_DIRECTORY",
    "GIT_INDEX_FILE",
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
];

/// The launcher lives beside the crate, at the workspace root.
fn repo_launcher() -> PathBuf {
    let repo = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("task-viewer sits inside the workspace root");
    repo.join("scripts/task-viewer.sh")
}

/// Copy the launcher under a test root, so `PROJECT_DIR` is that root and every
/// state, log, PID, stamp, and lock file lands under the test's own home.
fn stage_launcher(dir: &Path) -> PathBuf {
    let launcher = dir.join("scripts").join("task-viewer.sh");
    fs::create_dir_all(launcher.parent().expect("launcher parent")).expect("launcher scripts dir");
    fs::copy(repo_launcher(), &launcher).expect("copy launcher into temp dir");
    launcher
}

/// The launcher's state directory for a given home, mirroring its own rule.
fn state_dir(home: &Path, xdg: &Path) -> PathBuf {
    if cfg!(target_os = "macos") {
        home.join("Library/Logs/task-viewer")
    } else {
        xdg.join("task-viewer")
    }
}

/// Run a bash driver that sources the staged launcher.
fn run_driver(dir: &Path, driver: &str, envs: &[(&str, &str)]) -> std::process::Output {
    let path = dir.join("driver.sh");
    write_executable(&path, driver);
    let mut command = Command::new("bash");
    command
        .arg("--noprofile")
        .arg("--norc")
        .arg(&path)
        // Keep the launcher's state and log files out of the live directories.
        .env("HOME", dir.join("home"))
        .env("XDG_STATE_HOME", dir.join("state"));
    for (name, value) in envs {
        command.env(name, value);
    }
    for name in GIT_ENV {
        command.env_remove(name);
    }
    command.output().expect("run bash")
}

#[cfg(unix)]
fn write_executable(path: &Path, body: &str) {
    fs::write(path, body).expect("write script");
    let mut permissions = fs::metadata(path).expect("script metadata").permissions();
    permissions.set_mode(0o755);
    fs::set_permissions(path, permissions).expect("chmod script");
}

/// Source the launcher without dispatching, then exercise `is_ours` against
/// the fake `ps`. The positional probe matches no dispatcher arm, so a missing
/// main guard would print usage and exit before the assertions run.
const DRIVER: &str = r#"#!/bin/bash
set -u
set -- source-guard-probe
# A function beats every PATH entry the launcher prepends, so a real procps in
# /usr/local/bin or /opt/homebrew/bin cannot answer in place of the fake.
ps() {
    case " $* " in
        *" -ww "*) printf '%s\n' "$FAKE_PS_ARGS" ;;
    esac
}
# shellcheck source=/dev/null
. "$SCRIPT_PATH"
BINARY="$LONG_BINARY"
if ! is_ours 4242; then
    echo "is_ours rejected the full long path" >&2
    exit 10
fi
BINARY="$OTHER_BINARY"
if is_ours 4242; then
    echo "is_ours accepted a path ps never printed" >&2
    exit 11
fi
printf 'long-ok\nforeign-rejected\n'
"#;

#[test]
fn launcher_is_ours_reads_the_full_command_line() {
    let dir = unique_temp_dir("launcher_ps");
    fs::create_dir_all(&dir).expect("temp dir");
    let driver = dir.join("driver.sh");
    write_executable(&driver, DRIVER);

    let long_binary = dir
        .join("long")
        .join("x".repeat(220))
        .join("task-viewer")
        .to_string_lossy()
        .into_owned();
    assert!(
        long_binary.len() > 200,
        "the fixture path must exceed 200 bytes: {long_binary}"
    );
    let other_binary = dir
        .join("other")
        .join("task-viewer")
        .to_string_lossy()
        .into_owned();

    let launcher = dir.join("scripts").join("task-viewer.sh");
    fs::create_dir_all(launcher.parent().expect("launcher parent")).expect("launcher scripts dir");
    // Source a copy under the temp dir: the launcher derives PROJECT_DIR from
    // its own path, so its legacy cleanup stays inside the test's root instead
    // of deleting and moving files at the checkout root.
    fs::copy(repo_launcher(), &launcher).expect("copy launcher into temp dir");
    assert!(
        launcher.is_file(),
        "launcher copy missing at {}",
        launcher.display()
    );

    let mut command = Command::new("bash");
    command
        .arg("--noprofile")
        .arg("--norc")
        .arg(&driver)
        // Keep the launcher's state and log files out of the live directories.
        .env("HOME", dir.join("home"))
        .env("XDG_STATE_HOME", dir.join("state"))
        .env("SCRIPT_PATH", &launcher)
        .env("LONG_BINARY", &long_binary)
        .env("OTHER_BINARY", &other_binary)
        .env("FAKE_PS_ARGS", &long_binary);
    for name in GIT_ENV {
        command.env_remove(name);
    }

    let output = command.output().expect("run bash");
    assert!(
        output.status.success(),
        "launcher probe failed ({:?})\nstdout: {}\nstderr: {}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr),
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("long-ok"),
        "the long path must be recognized: {stdout}"
    );
    assert!(
        stdout.contains("foreign-rejected"),
        "a path ps never printed must be rejected: {stdout}"
    );

    let _ = fs::remove_dir_all(&dir);
}

/// Stage a checkout-shaped root with an executable `target/release/task-viewer`
/// and return its launcher copy.
fn stage_root(dir: &Path) -> PathBuf {
    fs::create_dir_all(dir.join("target/release")).expect("release dir");
    write_executable(
        &dir.join("target/release/task-viewer"),
        "#!/bin/bash\nexit 0\n",
    );
    stage_launcher(dir)
}

/// Drive `is_ours` with a staged `ps` line for every printed form.
const IS_OURS_DRIVER: &str = r#"#!/bin/bash
set -u
set -- source-guard-probe
ps() {
    case " $* " in
        *" -ww "*) printf '%s\n' "$FAKE_PS_ARGS" ;;
    esac
}
# shellcheck source=/dev/null
. "$SCRIPT_PATH"
notify() { :; }
PATH="$PROJECT_DIR/target/release:$PATH"
check() {
    local name="$1" expected="$2"
    FAKE_PS_ARGS="$3"
    if is_ours 4242; then
        got=yes
    else
        got=no
    fi
    if [ "$got" = "$expected" ]; then
        printf '%s-ok\n' "$name"
    else
        printf '%s-FAIL (got %s)\n' "$name" "$got"
    fi
}
check absolute yes "$BINARY"
check absolute-arg yes "$BINARY --serve"
check relative yes "./target/release/task-viewer"
check relative-plain yes "target/release/task-viewer"
check bare yes "task-viewer"
check moved yes "/old/mv/target/release/task-viewer"
check moved-space yes "/old/My Projects/target/release/task-viewer"
check moved-arg yes "/old/mv/target/release/task-viewer --serve"
check foreign-absolute no "/somewhere/else/task-viewer"
check foreign-relative no "../elsewhere/task-viewer"
check foreign-interpreter no "python3 /old/mv/target/release/task-viewer"
check foreign-interpreter-abs no "/usr/bin/python3 /old/mv/target/release/task-viewer"
check foreign-backup no "/old/mv/target/release/task-viewer-backup"
check empty no ""
"#;

/// Covers: `is_ours` accepts a staged `ps` line printing the binary as
/// `./target/release/task-viewer`, one printing the absolute binary followed by
/// an argument, and one printing a bare `task-viewer` name resolved on `PATH`,
/// plus a release binary at another checkout's path (a path holding a space and
/// a trailing argument included), and rejects a path outside the checkout, a
/// `task-viewer-backup`, and an interpreter whose argument names such a binary.
#[test]
fn launcher_is_ours_resolves_every_printed_form() {
    let dir = unique_temp_dir("launcher_is_ours");
    let launcher = stage_root(&dir);

    let output = run_driver(
        &dir,
        IS_OURS_DRIVER,
        &[(
            "SCRIPT_PATH",
            launcher.to_str().expect("the temp path is valid UTF-8"),
        )],
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success(),
        "the driver failed ({:?})\nstdout: {stdout}\nstderr: {}",
        output.status,
        String::from_utf8_lossy(&output.stderr),
    );
    for marker in [
        "absolute-ok",
        "absolute-arg-ok",
        "relative-ok",
        "relative-plain-ok",
        "bare-ok",
        "moved-ok",
        "moved-space-ok",
        "moved-arg-ok",
        "foreign-absolute-ok",
        "foreign-relative-ok",
        "foreign-interpreter-ok",
        "foreign-interpreter-abs-ok",
        "foreign-backup-ok",
        "empty-ok",
    ] {
        assert!(
            stdout.lines().any(|line| line == marker),
            "missing {marker} in: {stdout}",
        );
    }

    let _ = fs::remove_dir_all(&dir);
}

/// Covers: every printed form `is_ours` accepts still resolves when the checkout
/// path holds a space, so the whole-line comparison carries the absolute forms
/// and the token walk keeps the relative and bare forms.
#[test]
fn launcher_is_ours_accepts_a_checkout_path_with_a_space() {
    let dir = unique_temp_dir("launcher_is_ours_space").join("My Projects");
    let launcher = stage_root(&dir);

    let output = run_driver(
        &dir,
        IS_OURS_DRIVER,
        &[(
            "SCRIPT_PATH",
            launcher.to_str().expect("the temp path is valid UTF-8"),
        )],
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success(),
        "the driver failed ({:?})\nstdout: {stdout}\nstderr: {}",
        output.status,
        String::from_utf8_lossy(&output.stderr),
    );
    for marker in [
        "absolute-ok",
        "absolute-arg-ok",
        "relative-ok",
        "relative-plain-ok",
        "bare-ok",
        "moved-ok",
        "moved-space-ok",
        "moved-arg-ok",
        "foreign-absolute-ok",
        "foreign-relative-ok",
        "foreign-interpreter-ok",
        "foreign-interpreter-abs-ok",
        "foreign-backup-ok",
        "empty-ok",
    ] {
        assert!(
            stdout.lines().any(|line| line == marker),
            "missing {marker} under a space path in: {stdout}",
        );
    }

    let _ = fs::remove_dir_all(&dir);
}

/// Report a `status` for a PID whose `ps` line names another checkout's release
/// binary, which is what a checkout moved after its server started leaves.
const MOVED_STATUS_DRIVER: &str = r#"#!/bin/bash
set -u
set -- source-guard-probe
ps() {
    case " $* " in
        *" -ww "*) printf '%s\n' "$MOVED_PATH" ;;
    esac
}
# shellcheck source=/dev/null
. "$SCRIPT_PATH"
notify() { :; }
port_pid() { :; }
echo 4242 >"$PID_FILE"
do_status
echo "status=$?"
"#;

/// Covers: `status` reports a server started from a checkout that has since
/// moved as running, naming its PID and the path it was started from as a third
/// line, and exits 0.
#[test]
fn launcher_status_reports_a_moved_checkout() {
    let dir = unique_temp_dir("launcher_moved_status");
    let launcher = stage_root(&dir);
    // A path that no longer exists, holding a space, followed by a trailing
    // argument, so the verbatim recovery, the space, and the argument rule are
    // all exercised.
    let reported = dir
        .join("gone/My Projects/target/release/task-viewer")
        .to_string_lossy()
        .into_owned();
    let moved = format!("{reported} --serve");

    let output = run_driver(
        &dir,
        MOVED_STATUS_DRIVER,
        &[
            (
                "SCRIPT_PATH",
                launcher.to_str().expect("the temp path is valid UTF-8"),
            ),
            ("MOVED_PATH", &moved),
        ],
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success(),
        "the driver failed ({:?})\nstdout: {stdout}\nstderr: {}",
        output.status,
        String::from_utf8_lossy(&output.stderr),
    );
    assert!(
        stdout.lines().any(|line| line == "status=0"),
        "a moved server must read as running: {stdout}",
    );
    assert!(
        stdout.contains("task-viewer is running (PID: 4242)"),
        "the moved server's PID must be named: {stdout}",
    );
    let third = format!("Started from: {reported}");
    assert!(
        stdout.lines().any(|line| line == third),
        "the started-from path must be reported intact: {stdout}",
    );

    let _ = fs::remove_dir_all(&dir);
}

/// Report a `status` for a PID whose `ps` line names this checkout's own release
/// binary, which is what a server started from this checkout leaves.
const SAME_CHECKOUT_STATUS_DRIVER: &str = r#"#!/bin/bash
set -u
set -- source-guard-probe
ps() {
    case " $* " in
        *" -ww "*) printf '%s\n' "$BINARY" ;;
    esac
}
# shellcheck source=/dev/null
. "$SCRIPT_PATH"
notify() { :; }
port_pid() { :; }
echo 4242 >"$PID_FILE"
do_status
echo "status=$?"
"#;

/// Covers: `status` for a server started from this checkout prints exactly its
/// two lines, the PID line and the `Access at:` URL, with no `Started from:`
/// line, and exits 0.
#[test]
fn launcher_status_keeps_two_lines_for_a_same_checkout_server() {
    let dir = unique_temp_dir("launcher_same_checkout_status");
    let launcher = stage_root(&dir);

    let output = run_driver(
        &dir,
        SAME_CHECKOUT_STATUS_DRIVER,
        &[(
            "SCRIPT_PATH",
            launcher.to_str().expect("the temp path is valid UTF-8"),
        )],
    );
    assert!(
        output.status.success(),
        "the driver failed ({:?})\nstdout: {}\nstderr: {}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr),
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(
        stdout,
        "task-viewer is running (PID: 4242)\n\
         Access at: http://127.0.0.1:7880\n\
         status=0\n",
        "a same-checkout server must print exactly its two status lines",
    );

    let _ = fs::remove_dir_all(&dir);
}

/// Stop a real process the launcher reads as a moved checkout's release binary.
/// The fake `ps` answers only while the target is alive and not a zombie, so the
/// stop's own liveness loop observes the signal taking effect.
const MOVED_STOP_DRIVER: &str = r#"#!/bin/bash
set -u
set -- source-guard-probe
alive() {
    local state
    state=$(command ps -p "$TARGET" -o stat= 2>/dev/null) || return 1
    case "$state" in
        ""|Z*) return 1 ;;
    esac
}
ps() {
    case " $* " in
        *" -ww "*) alive && printf '%s\n' "$MOVED_PATH" ;;
    esac
}
# shellcheck source=/dev/null
. "$SCRIPT_PATH"
notify() { :; }
port_pid() { :; }
sleep 60 &
target=$!
TARGET=$target
echo "$target" >"$PID_FILE"
do_stop
echo "status=$?"
if kill -0 "$target" 2>/dev/null; then echo "server-alive"; else echo "server-dead"; fi
kill -9 "$target" 2>/dev/null || true
wait "$target" 2>/dev/null || true
"#;

/// Covers: a moved server whose `ps` line carries a trailing argument is
/// signalled by `stop`, and `stop` reports success only once it is gone.
#[test]
fn launcher_stop_reaches_a_moved_server() {
    let dir = unique_temp_dir("launcher_moved_stop");
    let launcher = stage_root(&dir);
    // Vanished path with a space and a trailing argument, so the recovery and
    // the trailing-argument rule both run.
    let moved = dir
        .join("gone/My Projects/target/release/task-viewer --serve")
        .to_string_lossy()
        .into_owned();

    let output = run_driver(
        &dir,
        MOVED_STOP_DRIVER,
        &[
            (
                "SCRIPT_PATH",
                launcher.to_str().expect("the temp path is valid UTF-8"),
            ),
            ("MOVED_PATH", &moved),
        ],
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success(),
        "the driver failed ({:?})\nstdout: {stdout}\nstderr: {}",
        output.status,
        String::from_utf8_lossy(&output.stderr),
    );
    assert!(
        stdout.lines().any(|line| line == "status=0"),
        "the stop must report success: {stdout}",
    );
    assert!(
        stdout.contains("task-viewer stopped"),
        "the stop must report a stop: {stdout}",
    );
    assert!(
        stdout.lines().any(|line| line == "server-dead"),
        "the moved server must be gone: {stdout}",
    );
    assert!(
        !stdout.contains("task-viewer is not running"),
        "a moved server must not read as not running: {stdout}",
    );

    let _ = fs::remove_dir_all(&dir);
}

/// Hold a PID the launcher reads as a moved checkout's release binary while its
/// kill does nothing, so the stop has to report a survivor.
const MOVED_SURVIVOR_DRIVER: &str = r#"#!/bin/bash
set -u
set -- source-guard-probe
ps() {
    case " $* " in
        *" -ww "*) printf '%s\n' "$MOVED_PATH" ;;
    esac
}
# shellcheck source=/dev/null
. "$SCRIPT_PATH"
notify() { :; }
sleep() { :; }
kill() { return 0; }
echo 4242 >"$PID_FILE"
do_stop
echo "status=$?"
"#;

/// Covers: a moved-class process that survives `kill -9` exits non-zero and is
/// named, instead of falling through to a reported stop.
#[test]
fn launcher_stop_reports_a_moved_survivor() {
    let dir = unique_temp_dir("launcher_moved_survivor");
    let launcher = stage_root(&dir);
    let moved = dir
        .join("gone/target/release/task-viewer")
        .to_string_lossy()
        .into_owned();

    let output = run_driver(
        &dir,
        MOVED_SURVIVOR_DRIVER,
        &[
            (
                "SCRIPT_PATH",
                launcher.to_str().expect("the temp path is valid UTF-8"),
            ),
            ("MOVED_PATH", &moved),
        ],
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success(),
        "the driver failed ({:?})\nstdout: {stdout}\nstderr: {}",
        output.status,
        String::from_utf8_lossy(&output.stderr),
    );
    assert!(
        stdout.lines().any(|line| line == "status=1"),
        "a moved survivor must exit non-zero: {stdout}",
    );
    assert!(
        stdout.contains("task-viewer did not stop (PID: 4242 is still running)"),
        "the survivor must be named: {stdout}",
    );
    assert!(
        !stdout.contains("task-viewer stopped"),
        "a survivor must not read as stopped: {stdout}",
    );

    let _ = fs::remove_dir_all(&dir);
}

/// Run `start` against an already-running moved server, with the binary counted
/// as current so the already-running branch runs.
const MOVED_START_DRIVER: &str = r#"#!/bin/bash
set -u
set -- source-guard-probe
ps() {
    case " $* " in
        *" -ww "*) printf '%s\n' "$MOVED_PATH" ;;
    esac
}
# shellcheck source=/dev/null
. "$SCRIPT_PATH"
notify() { :; }
open() { :; }
xdg-open() { :; }
port_pid() { :; }
is_outdated() { return 1; }
echo 4242 >"$PID_FILE"
start_binary
echo "status=$?"
"#;

/// Covers: `start` reports an already-running moved server by its PID and its
/// started-from path instead of calling it another process.
#[test]
fn launcher_start_names_a_moved_server() {
    let dir = unique_temp_dir("launcher_moved_start");
    let launcher = stage_root(&dir);
    let moved = dir
        .join("gone/My Projects/target/release/task-viewer")
        .to_string_lossy()
        .into_owned();

    let output = run_driver(
        &dir,
        MOVED_START_DRIVER,
        &[
            (
                "SCRIPT_PATH",
                launcher.to_str().expect("the temp path is valid UTF-8"),
            ),
            ("MOVED_PATH", &moved),
        ],
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success(),
        "the driver failed ({:?})\nstdout: {stdout}\nstderr: {}",
        output.status,
        String::from_utf8_lossy(&output.stderr),
    );
    assert!(
        stdout.lines().any(|line| line == "status=0"),
        "an already-running start must succeed: {stdout}",
    );
    assert!(
        stdout.contains("task-viewer is already running (PID: 4242)"),
        "the running server must be named: {stdout}",
    );
    let third = format!("Started from: {moved}");
    assert!(
        stdout.lines().any(|line| line == third),
        "the moved path must be reported intact: {stdout}",
    );
    assert!(
        !stdout.contains("another process"),
        "the moved server must not read as a stranger: {stdout}",
    );

    let _ = fs::remove_dir_all(&dir);
}

/// Run the outdated-binary restart branch against a moved server whose stop
/// fails, so the branch's own message has to name the running path.
const MOVED_RESTART_DRIVER: &str = r#"#!/bin/bash
set -u
set -- source-guard-probe
ps() {
    case " $* " in
        *" -ww "*) printf '%s\n' "$MOVED_PATH" ;;
    esac
}
# shellcheck source=/dev/null
. "$SCRIPT_PATH"
notify() { :; }
port_pid() { :; }
is_outdated() { return 0; }
do_stop() { return 1; }
echo 4242 >"$PID_FILE"
start_binary
echo "status=$?"
"#;

/// Covers: the restart branch names a moved server's started-from path instead
/// of treating it as an anonymous process.
#[test]
fn launcher_restart_names_a_moved_server() {
    let dir = unique_temp_dir("launcher_moved_restart");
    let launcher = stage_root(&dir);
    let moved = dir
        .join("gone/My Projects/target/release/task-viewer")
        .to_string_lossy()
        .into_owned();

    let output = run_driver(
        &dir,
        MOVED_RESTART_DRIVER,
        &[
            (
                "SCRIPT_PATH",
                launcher.to_str().expect("the temp path is valid UTF-8"),
            ),
            ("MOVED_PATH", &moved),
        ],
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success(),
        "the driver failed ({:?})\nstdout: {stdout}\nstderr: {}",
        output.status,
        String::from_utf8_lossy(&output.stderr),
    );
    assert!(
        stdout.lines().any(|line| line == "status=1"),
        "a failed restart must exit non-zero: {stdout}",
    );
    assert!(
        stdout.contains("restarting on it"),
        "the restart branch must run: {stdout}",
    );
    let named = format!("The running server was started from: {moved}");
    assert!(
        stdout.lines().any(|line| line == named),
        "the restart must name the moved path: {stdout}",
    );
    assert!(
        !stdout.contains("another process"),
        "the moved server must not read as a stranger: {stdout}",
    );

    let _ = fs::remove_dir_all(&dir);
}

/// Hold the port with a process whose command line is not a release binary and
/// record every signal the launcher sends.
const FOREIGN_PORT_DRIVER: &str = r#"#!/bin/bash
set -u
set -- source-guard-probe
ps() {
    case " $* " in
        *" -ww "*) printf '%s\n' "/bin/sleep 60" ;;
    esac
}
# shellcheck source=/dev/null
. "$SCRIPT_PATH"
notify() { :; }
port_pid() { echo 4242; }
kill() {
    printf '%s\n' "$*" >>"$KILL_LOG"
    return 0
}
start_binary
echo "status=$?"
"#;

/// Covers: an unrelated listener on the port still gets the "held by another
/// process" refusal and is never signalled.
#[test]
fn launcher_start_refuses_an_unrelated_listener() {
    let dir = unique_temp_dir("launcher_foreign_port");
    let launcher = stage_root(&dir);
    let kill_log = dir.join("kills.log");

    let output = run_driver(
        &dir,
        FOREIGN_PORT_DRIVER,
        &[
            (
                "SCRIPT_PATH",
                launcher.to_str().expect("the temp path is valid UTF-8"),
            ),
            (
                "KILL_LOG",
                kill_log.to_str().expect("the temp path is valid UTF-8"),
            ),
        ],
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success(),
        "the driver failed ({:?})\nstdout: {stdout}\nstderr: {}",
        output.status,
        String::from_utf8_lossy(&output.stderr),
    );
    assert!(
        stdout.lines().any(|line| line == "status=1"),
        "the start must refuse: {stdout}",
    );
    assert!(
        stdout.contains("Port 7880 is held by another process (PID: 4242)"),
        "the unrelated listener must be named: {stdout}",
    );
    let signals = fs::read_to_string(&kill_log).unwrap_or_default();
    assert!(
        signals.is_empty(),
        "no signal may reach the unrelated listener, logged: {signals}",
    );

    let _ = fs::remove_dir_all(&dir);
}

/// Hold a port the port tools cannot name, so the launcher's `port_answers`
/// refusal is the one that has to stop the start.
const NO_PORT_TOOL_DRIVER: &str = r#"#!/bin/bash
set -u
set -- source-guard-probe
# shellcheck source=/dev/null
. "$SCRIPT_PATH"
notify() { :; }
# `has_port_tool` gates only `is_listening`; the `port_pid` stub is what keeps
# the real PID branch from firing, so the PID-less `port_answers` refusal is
# reached.
has_port_tool() { return 1; }
port_pid() { :; }
port_answers() { return 0; }
start_binary
echo "status=$?"
"#;

/// Covers: with no port tool able to name the holder, a port that answers
/// refuses with the PID-less message and a non-zero exit before any start is
/// attempted. Removing the `port_answers` refusal lets the start proceed, so
/// the `Starting task-viewer...` assertion fails and the refusal message is
/// absent.
#[test]
fn launcher_start_refuses_a_port_no_tool_can_name() {
    let dir = unique_temp_dir("launcher_no_port_tool");
    let launcher = stage_root(&dir);

    let output = run_driver(
        &dir,
        NO_PORT_TOOL_DRIVER,
        &[(
            "SCRIPT_PATH",
            launcher.to_str().expect("the temp path is valid UTF-8"),
        )],
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success(),
        "the driver failed ({:?})\nstdout: {stdout}\nstderr: {}",
        output.status,
        String::from_utf8_lossy(&output.stderr),
    );
    assert!(
        stdout.lines().any(|line| line == "status=1"),
        "the start must refuse with a non-zero exit: {stdout}",
    );
    assert!(
        stdout.contains("Port 7880 is held by another process; not starting task-viewer."),
        "the PID-less refusal must be printed: {stdout}",
    );
    assert!(
        !stdout.contains("Starting task-viewer..."),
        "the refusal must come before any start attempt: {stdout}",
    );

    let _ = fs::remove_dir_all(&dir);
}

/// Aim a stop at a live unrelated process and record every signal the launcher
/// sends. The real `kill` stays available for the liveness check.
const FOREIGN_STOP_DRIVER: &str = r#"#!/bin/bash
set -u
set -- source-guard-probe
# shellcheck source=/dev/null
. "$SCRIPT_PATH"
notify() { :; }
port_pid() { :; }
ps() {
    case " $* " in
        *" -ww "*) printf '%s\n' "/bin/sleep 60" ;;
    esac
}
sleep 60 &
foreign=$!
echo "$foreign" >"$PID_FILE"
kill() {
    printf '%s\n' "$*" >>"$KILL_LOG"
    return 0
}
do_stop
echo "status=$?"
unset -f kill
if kill -0 "$foreign" 2>/dev/null; then
    echo "foreign-alive"
else
    echo "foreign-dead"
fi
kill -9 "$foreign" 2>/dev/null || true
wait "$foreign" 2>/dev/null || true
"#;

/// Covers: a stop aimed at a PID belonging to an unrelated program sends it no
/// signal, so neither the graceful `kill` nor the `kill -9` fires.
#[test]
fn launcher_stop_leaves_a_foreign_process_alone() {
    let dir = unique_temp_dir("launcher_foreign_stop");
    let launcher = stage_root(&dir);
    let kill_log = dir.join("kills.log");

    let output = run_driver(
        &dir,
        FOREIGN_STOP_DRIVER,
        &[
            (
                "SCRIPT_PATH",
                launcher.to_str().expect("the temp path is valid UTF-8"),
            ),
            (
                "KILL_LOG",
                kill_log.to_str().expect("the temp path is valid UTF-8"),
            ),
        ],
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success(),
        "the driver failed ({:?})\nstdout: {stdout}\nstderr: {}",
        output.status,
        String::from_utf8_lossy(&output.stderr),
    );
    assert!(
        stdout.contains("task-viewer is not running"),
        "a foreign PID must read as not running: {stdout}",
    );
    assert!(
        stdout.lines().any(|line| line == "status=0"),
        "the stop must report success: {stdout}",
    );
    assert!(
        stdout.lines().any(|line| line == "foreign-alive"),
        "the unrelated process must survive: {stdout}",
    );
    let signals = fs::read_to_string(&kill_log).unwrap_or_default();
    assert!(
        signals.is_empty(),
        "no signal may reach the unrelated process, logged: {signals}",
    );

    let _ = fs::remove_dir_all(&dir);
}

/// Pass the running check with a live foreign process, then answer every later
/// probe as that process, so both `is_ours` guards before `do_stop`'s kills see
/// a foreign PID. The fake `ps` models the PID-reuse race the guards exist for:
/// the running check read the PID as this checkout's server, and the PID
/// belonged to a foreign process by the time the kill sites re-checked it.
const REUSED_FOREIGN_PID_DRIVER: &str = r#"#!/bin/bash
set -u
set -- source-guard-probe
# shellcheck source=/dev/null
. "$SCRIPT_PATH"
notify() { :; }
port_pid() { :; }
ps() {
    case " $* " in
        *" -ww "*)
            # Only the liveness check answers as this checkout's binary; the
            # guards and the re-test ask from `do_stop` and see the foreign line.
            case " ${FUNCNAME[*]} " in
                *" is_running "*) printf '%s\n' "$BINARY" ;;
                *) printf '%s\n' "/bin/sleep 60" ;;
            esac
            ;;
    esac
}
# Launch the foreign process before stubbing sleep: a stub in place first would
# turn this background job into a no-op subshell, and the liveness probe below
# would then read a process that is already gone.
sleep 60 &
foreign=$!
echo "$foreign" >"$PID_FILE"
sleep() { :; }
kill() {
    printf '%s\n' "$*" >>"$KILL_LOG"
    return 0
}
do_stop
echo "status=$?"
# Drop the logging stub first, so the trailing `kill -9 "$foreign"` cleanup
# below reaches the real builtin instead of appending to $KILL_LOG. The probe
# asks `command ps` to reach the real `ps` past this driver's stub above, and
# rejects a zombie state that `kill -0` would accept, so an exited child reads
# as dead.
unset -f kill
state=$(command ps -p "$foreign" -o stat= 2>/dev/null) || state=""
case "$state" in
    "" | Z*) echo "foreign-dead" ;;
    *) echo "foreign-alive" ;;
esac
kill -9 "$foreign" 2>/dev/null || true
wait "$foreign" 2>/dev/null || true
"#;

/// Covers: a stop that passes the running check with a PID a foreign process now
/// owns reaches both kill sites and sends it no signal, so it stays alive.
///
/// The empty kill log is what makes each `is_ours` guard load-bearing: removing
/// either `if is_ours "$pid"; then` wrapper around `kill "$pid"` or `kill -9
/// "$pid"` in `do_stop` logs that signal here and fails this test, checked by
/// deleting each guard from a copy of the launcher in turn.
#[test]
fn launcher_stop_guards_each_kill_against_a_foreign_pid() {
    let dir = unique_temp_dir("launcher_reused_foreign_stop");
    let launcher = stage_root(&dir);
    let kill_log = dir.join("kills.log");

    let output = run_driver(
        &dir,
        REUSED_FOREIGN_PID_DRIVER,
        &[
            (
                "SCRIPT_PATH",
                launcher.to_str().expect("the temp path is valid UTF-8"),
            ),
            (
                "KILL_LOG",
                kill_log.to_str().expect("the temp path is valid UTF-8"),
            ),
        ],
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success(),
        "the driver failed ({:?})\nstdout: {stdout}\nstderr: {}",
        output.status,
        String::from_utf8_lossy(&output.stderr),
    );
    assert!(
        !stdout.contains("task-viewer is not running"),
        "the stop must pass the early return: {stdout}",
    );
    assert!(
        stdout.contains("Stopping task-viewer (PID: "),
        "the stop must read the foreign PID past the running check: {stdout}",
    );
    assert!(
        stdout.contains("Force stopping..."),
        "the stop must reach the second kill site: {stdout}",
    );
    assert!(
        stdout.lines().any(|line| line == "status=0"),
        "the stop must report success: {stdout}",
    );
    assert!(
        stdout.lines().any(|line| line == "foreign-alive"),
        "the foreign process must survive: {stdout}",
    );
    let signals = fs::read_to_string(&kill_log).unwrap_or_default();
    assert!(
        signals.is_empty(),
        "no signal may reach the foreign process, logged: {signals}",
    );

    let _ = fs::remove_dir_all(&dir);
}

/// Hold a PID the launcher must read as its own server while its kill does
/// nothing, so the stop has to report a survivor.
const SURVIVOR_DRIVER: &str = r#"#!/bin/bash
set -u
set -- source-guard-probe
# shellcheck source=/dev/null
. "$SCRIPT_PATH"
notify() { :; }
sleep() { :; }
ps() {
    case " $* " in
        *" -ww "*) printf '%s\n' "$BINARY" ;;
    esac
}
kill() { return 0; }
echo 4242 >"$PID_FILE"
do_stop
echo "status=$?"
"#;

/// Covers: a stop whose process survives `kill -9` exits non-zero and does not
/// print "stopped".
#[test]
fn launcher_stop_reports_a_survivor() {
    let dir = unique_temp_dir("launcher_survivor");
    let launcher = stage_root(&dir);

    let output = run_driver(
        &dir,
        SURVIVOR_DRIVER,
        &[(
            "SCRIPT_PATH",
            launcher.to_str().expect("the temp path is valid UTF-8"),
        )],
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success(),
        "the driver failed ({:?})\nstdout: {stdout}\nstderr: {}",
        output.status,
        String::from_utf8_lossy(&output.stderr),
    );
    assert!(
        stdout.lines().any(|line| line == "status=1"),
        "a survivor must exit non-zero: {stdout}",
    );
    assert!(
        stdout.contains("did not stop"),
        "the survivor must be reported: {stdout}",
    );
    assert!(
        !stdout.contains("task-viewer stopped"),
        "a survivor must not read as stopped: {stdout}",
    );

    let _ = fs::remove_dir_all(&dir);
}

/// Launch a real process the launcher reads as its own server, then force the
/// start's listen probe to fail so the timeout cleanup runs.
const START_TIMEOUT_DRIVER: &str = r#"#!/bin/bash
set -u
set -- source-guard-probe
# shellcheck source=/dev/null
. "$SCRIPT_PATH"
notify() { :; }
sleep() { :; }
port_pid() { :; }
port_answers() { return 1; }
is_listening() { return 1; }
start_detached() {
    "$BINARY" 300 >/dev/null 2>&1 &
    echo $! >"$PID_FILE"
    echo $! >"$PID_LOG"
    return 0
}
start_binary
echo "status=$?"
# The stubbed sleep made the probe loops instant; restore the real one so the
# reap can be observed.
unset -f sleep
server=$(cat "$PID_LOG" 2>/dev/null)
for _ in {1..40}; do
    if ! kill -0 "$server" 2>/dev/null; then
        echo "server-dead"
        exit 0
    fi
    sleep 0.05
done
echo "server-alive"
"#;

/// Covers: a forced start timeout leaves no live server process.
#[cfg(unix)]
#[test]
fn launcher_start_timeout_terminates_the_server() {
    let dir = unique_temp_dir("launcher_start_timeout");
    let launcher = stage_root(&dir);
    // A binary that blocks without arguments, so the timeout has a live process
    // to clean up. `ps` prints the argv path, which is what `is_ours` reads.
    let sleep_binary = ["/bin/sleep", "/usr/bin/sleep"]
        .iter()
        .find(|path| Path::new(path).exists())
        .expect("a system sleep binary");
    fs::remove_file(dir.join("target/release/task-viewer")).expect("replace the staged binary");
    std::os::unix::fs::symlink(sleep_binary, dir.join("target/release/task-viewer"))
        .expect("stage a blocking binary");

    let pid_log = dir.join("pid.log");
    let output = run_driver(
        &dir,
        START_TIMEOUT_DRIVER,
        &[
            (
                "SCRIPT_PATH",
                launcher.to_str().expect("the temp path is valid UTF-8"),
            ),
            (
                "PID_LOG",
                pid_log.to_str().expect("the temp path is valid UTF-8"),
            ),
        ],
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success(),
        "the driver failed ({:?})\nstdout: {stdout}\nstderr: {}",
        output.status,
        String::from_utf8_lossy(&output.stderr),
    );
    assert!(
        stdout.lines().any(|line| line == "status=1"),
        "a timed-out start must fail: {stdout}",
    );
    assert!(
        stdout.contains("Failed to start"),
        "the timeout must be reported: {stdout}",
    );
    assert!(
        stdout.lines().any(|line| line == "server-dead"),
        "the timed-out server must be gone: {stdout}",
    );

    let _ = fs::remove_dir_all(&dir);
}

/// Covers: a failed start under a checkout path holding a space signals the
/// process it launched. The whole-line comparison is what lets the cleanup
/// recognize that process; a token split at the path's space never matches, so
/// the server would survive.
#[cfg(unix)]
#[test]
fn launcher_start_timeout_under_a_space_path_terminates_the_server() {
    let dir = unique_temp_dir("launcher_space_start_timeout").join("My Projects");
    let launcher = stage_root(&dir);
    // A binary that blocks without arguments, so the timeout has a live process
    // to clean up. `ps` prints the argv path, which is what `is_ours` reads.
    let sleep_binary = ["/bin/sleep", "/usr/bin/sleep"]
        .iter()
        .find(|path| Path::new(path).exists())
        .expect("a system sleep binary");
    fs::remove_file(dir.join("target/release/task-viewer")).expect("replace the staged binary");
    std::os::unix::fs::symlink(sleep_binary, dir.join("target/release/task-viewer"))
        .expect("stage a blocking binary");

    let pid_log = dir.join("pid.log");
    let output = run_driver(
        &dir,
        START_TIMEOUT_DRIVER,
        &[
            (
                "SCRIPT_PATH",
                launcher.to_str().expect("the temp path is valid UTF-8"),
            ),
            (
                "PID_LOG",
                pid_log.to_str().expect("the temp path is valid UTF-8"),
            ),
        ],
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success(),
        "the driver failed ({:?})\nstdout: {stdout}\nstderr: {}",
        output.status,
        String::from_utf8_lossy(&output.stderr),
    );
    assert!(
        stdout.lines().any(|line| line == "status=1"),
        "a timed-out start must fail: {stdout}",
    );
    assert!(
        stdout.contains("Failed to start"),
        "the timeout must be reported: {stdout}",
    );
    assert!(
        stdout.lines().any(|line| line == "server-dead"),
        "the timed-out server under a space path must be gone: {stdout}",
    );

    let _ = fs::remove_dir_all(&dir);
}

/// Covers: a `status` invocation run while another invocation holds the lock
/// waits for the holder to release it before reading the PID file, so it never
/// reads a concurrent start's half-written file.
#[test]
fn launcher_status_waits_for_the_lock_holder() {
    let dir = unique_temp_dir("launcher_lock_wait");
    let launcher = stage_root(&dir);
    let home = dir.join("home");
    let xdg = dir.join("state");
    let lock = state_dir(&home, &xdg).join("task-viewer.lock");
    fs::create_dir_all(&lock).expect("hold the lock");
    fs::write(lock.join("pid"), format!("{}\n", std::process::id())).expect("holder pid");
    // Isolate the port probe: the widened ownership rule adopts any task-viewer
    // release binary on the shared port, and a live server on this machine would
    // otherwise make this stopped-status check read as running. An empty `lsof`
    // names no listener.
    let bin = dir.join("bin");
    fs::create_dir_all(&bin).expect("stub bin dir");
    write_executable(&bin.join("lsof"), "#!/bin/bash\nexit 0\n");

    let mut child = Command::new("bash")
        .arg("--noprofile")
        .arg("--norc")
        .arg(&launcher)
        .arg("status")
        .env("HOME", &home)
        .env("XDG_STATE_HOME", &xdg)
        .env("TASK_VIEWER_PATH_FALLBACK", &bin)
        .env_remove("TASK_VIEWER_PORT")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn status");

    // A status that ignored the lock would finish in well under this window.
    let deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < deadline {
        if let Some(status) = child.try_wait().expect("poll status") {
            panic!("status finished while another invocation held the lock: {status:?}");
        }
        std::thread::sleep(Duration::from_millis(25));
    }

    fs::remove_dir_all(&lock).expect("release the lock");
    let output = wait_for_output(child, Duration::from_secs(10));
    let stdout = String::from_utf8_lossy(&output.stdout);
    // A stopped server is a non-zero status, so a script can branch on it.
    assert_eq!(
        output.status.code(),
        Some(1),
        "a stopped status must exit 1 ({:?})\nstdout: {stdout}\nstderr: {}",
        output.status,
        String::from_utf8_lossy(&output.stderr),
    );
    assert!(
        stdout.contains("task-viewer is not running"),
        "status must read the released PID file: {stdout}",
    );

    let _ = fs::remove_dir_all(&dir);
}

/// Covers: `status` exits 0 while a server is running and 1 while it is not,
/// so a script can branch on the command instead of parsing its text, and each
/// branch prints its own lines: the running branch the PID and the URL, the
/// stopped branch one line.
#[test]
fn launcher_status_exit_code_reports_whether_the_server_runs() {
    let dir = unique_temp_dir("launcher_status_exit");
    let launcher = stage_launcher(&dir);
    // Both `is_running` and `ps` are stubbed, so the test measures `do_status`'s
    // own output and exit codes. A `-ww` read prints nothing, so
    // `started_from_path` cannot add a Started-from line for the faked PID.
    let driver = format!(
        r#"#!/bin/bash
set -u
set -- source-guard-probe
. "{launcher}"
get_pid() {{ echo 4242; }}
is_running() {{ return 0; }}
ps() {{ return 0; }}
do_status || exit 10
echo "---stopped---"
is_running() {{ return 1; }}
if do_status; then exit 11; fi
exit 0
"#,
        launcher = launcher.display(),
    );
    let output = run_driver(&dir, &driver, &[]);
    assert!(
        output.status.success(),
        "status exit codes are wrong ({:?})\nstderr: {}",
        output.status,
        String::from_utf8_lossy(&output.stderr),
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(
        stdout,
        "task-viewer is running (PID: 4242)\n\
         Access at: http://127.0.0.1:7880\n\
         ---stopped---\n\
         task-viewer is not running\n",
        "each status branch must print its own lines",
    );

    let _ = fs::remove_dir_all(&dir);
}

/// Force the outdated-binary restart branch while the stop helper reports that
/// it could not take the old server down.
const RESTART_STOP_FAILS_DRIVER: &str = r#"#!/bin/bash
set -u
set -- source-guard-probe
# shellcheck source=/dev/null
. "$SCRIPT_PATH"
notify() { :; }
is_running() { return 0; }
is_outdated() { return 0; }
do_stop() { return 1; }
start_binary
echo "status=$?"
"#;

/// Covers: a restart whose stop fails exits non-zero and prints no "already
/// running" line, instead of reporting the surviving old server as a success.
#[test]
fn launcher_restart_reports_a_failed_stop() {
    let dir = unique_temp_dir("launcher_restart_stop_fail");
    let launcher = stage_root(&dir);

    let output = run_driver(
        &dir,
        RESTART_STOP_FAILS_DRIVER,
        &[(
            "SCRIPT_PATH",
            launcher.to_str().expect("the temp path is valid UTF-8"),
        )],
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success(),
        "the driver failed ({:?})\nstdout: {stdout}\nstderr: {}",
        output.status,
        String::from_utf8_lossy(&output.stderr),
    );
    assert!(
        stdout.lines().any(|line| line == "status=1"),
        "a failed restart must exit non-zero: {stdout}",
    );
    assert!(
        stdout.contains("restarting on it"),
        "the restart branch must run: {stdout}",
    );
    assert!(
        !stdout.contains("already running"),
        "a failed stop must not read as an already-running success: {stdout}",
    );

    let _ = fs::remove_dir_all(&dir);
}

/// Hold a lock whose live `ps` read comes back empty, as a restricted system
/// would answer, and run `acquire_lock` in the background.
const EMPTY_LIVE_PS_DRIVER: &str = r#"#!/bin/bash
set -u
set -- source-guard-probe
# shellcheck source=/dev/null
. "$SCRIPT_PATH"
notify() { :; }
# A live read that fails prints nothing, which must not read as "not a holder".
ps() { return 0; }
sleep 60 &
holder=$!
mkdir -p "$LOCK_DIR"
printf '%s\n' "$holder" >"$LOCK_DIR/pid"
printf '%s\n' "bash $SCRIPT_PATH status" >"$LOCK_DIR/cmd"
(
    acquire_lock
    printf 'acquired\n' >"$ACQUIRED_LOG"
    release_lock
) &
waiter=$!
# Fixed window: the waiter must stay blocked on the live holder.
for _ in {1..40}; do
    [ -e "$ACQUIRED_LOG" ] && break
    sleep 0.05
done
if [ -e "$ACQUIRED_LOG" ]; then
    echo "reclaimed-empty-read"
elif [ "$(cat "$LOCK_DIR/pid" 2>/dev/null)" != "$holder" ]; then
    echo "lock-changed"
else
    echo "waited"
fi
# Release the lock; the waiter must now acquire it and proceed.
rm -rf "$LOCK_DIR"
for _ in {1..200}; do
    [ -e "$ACQUIRED_LOG" ] && break
    sleep 0.05
done
if [ -e "$ACQUIRED_LOG" ]; then
    echo "acquired-after-release"
else
    echo "never-acquired"
fi
kill -9 "$holder" 2>/dev/null || true
wait "$holder" 2>/dev/null || true
wait "$waiter" 2>/dev/null || true
"#;

/// Covers: a lock whose recorded PID is alive and whose recorded line names the
/// launcher is still a holder when the live `ps` read comes back empty, so
/// `acquire_lock` keeps waiting and only proceeds once the lock is released.
#[test]
fn launcher_lock_waits_when_the_live_read_is_empty() {
    let dir = unique_temp_dir("launcher_empty_live_ps");
    let launcher = stage_root(&dir);
    let acquired = dir.join("acquired.log");

    let output = run_driver(
        &dir,
        EMPTY_LIVE_PS_DRIVER,
        &[
            (
                "SCRIPT_PATH",
                launcher.to_str().expect("the temp path is valid UTF-8"),
            ),
            (
                "ACQUIRED_LOG",
                acquired.to_str().expect("the temp path is valid UTF-8"),
            ),
        ],
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success(),
        "the driver failed ({:?})\nstdout: {stdout}\nstderr: {}",
        output.status,
        String::from_utf8_lossy(&output.stderr),
    );
    assert!(
        stdout.lines().any(|line| line == "waited"),
        "an empty live read must keep the waiter waiting: {stdout}",
    );
    assert!(
        stdout.lines().any(|line| line == "acquired-after-release"),
        "the waiter must acquire once the lock is released: {stdout}",
    );
    assert!(
        !stdout.contains("reclaimed-empty-read") && !stdout.contains("never-acquired"),
        "the waiter must neither reclaim early nor fail to acquire: {stdout}",
    );

    let _ = fs::remove_dir_all(&dir);
}

/// Wait on a live holder, then reach a second wait episode through
/// `require_lock_ownership` in the same shell, so the once-flag set by the first
/// wait must suppress the repeat.
const WAIT_LINE_DRIVER: &str = r#"#!/bin/bash
set -u
set -- source-guard-probe
# shellcheck source=/dev/null
. "$SCRIPT_PATH"
notify() { printf '%s\n' "$*" >>"$NOTIFY_LOG"; }
# A live read that fails prints nothing, which must not read as "not a holder".
ps() { return 0; }

# Episode 1: a live holder released while this shell waits.
sleep 60 &
holder1=$!
mkdir -p "$LOCK_DIR"
printf '%s\n' "$holder1" >"$LOCK_DIR/pid"
printf '%s\n' "bash $SCRIPT_PATH status" >"$LOCK_DIR/cmd"
( sleep 0.3; rm -rf "$LOCK_DIR" ) &
acquire_lock
printf 'acquired\n'
release_lock

# Episode 2: a second live holder reached through require_lock_ownership in the
# same shell, so the once-flag must suppress a second line and notification.
sleep 60 &
holder2=$!
mkdir -p "$LOCK_DIR"
printf '%s\n' "$holder2" >"$LOCK_DIR/pid"
printf '%s\n' "bash $SCRIPT_PATH status" >"$LOCK_DIR/cmd"
( sleep 0.3; rm -rf "$LOCK_DIR" ) &
require_lock_ownership
printf 'reacquired\n'
release_lock

printf 'holder1=%s\n' "$holder1"
printf 'holder2=%s\n' "$holder2"
kill -9 "$holder1" "$holder2" 2>/dev/null || true
wait "$holder1" 2>/dev/null || true
wait "$holder2" 2>/dev/null || true
"#;

/// Covers: a wait on a live holder prints one line naming the holder's PID and
/// sends one notification, and a second wait episode in the same process prints
/// and notifies no second time.
#[test]
fn launcher_announces_one_lock_wait() {
    let dir = unique_temp_dir("launcher_wait_line");
    let launcher = stage_root(&dir);
    let notify_log = dir.join("notify.log");

    let output = run_driver(
        &dir,
        WAIT_LINE_DRIVER,
        &[
            (
                "SCRIPT_PATH",
                launcher.to_str().expect("the temp path is valid UTF-8"),
            ),
            (
                "NOTIFY_LOG",
                notify_log.to_str().expect("the temp path is valid UTF-8"),
            ),
        ],
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success(),
        "the driver failed ({:?})\nstdout: {stdout}\nstderr: {}",
        output.status,
        String::from_utf8_lossy(&output.stderr),
    );
    assert!(
        stdout.lines().any(|line| line == "acquired"),
        "the first wait must acquire once the holder is released: {stdout}",
    );
    assert!(
        stdout.lines().any(|line| line == "reacquired"),
        "the re-entered wait must acquire once the second holder is released: {stdout}",
    );

    let holder1 = stdout
        .lines()
        .find_map(|line| line.strip_prefix("holder1="))
        .expect("the driver prints the first holder's PID");
    let holder2 = stdout
        .lines()
        .find_map(|line| line.strip_prefix("holder2="))
        .expect("the driver prints the second holder's PID");
    let wait_lines: Vec<&str> = stdout
        .lines()
        .filter(|line| line.contains("Waiting for another task-viewer command"))
        .collect();
    assert_eq!(
        wait_lines.len(),
        1,
        "one wait line is expected across both episodes: {stdout}",
    );
    assert!(
        wait_lines[0].contains(&format!("PID: {holder1}")),
        "the wait line must name the first holder's PID: {}",
        wait_lines[0],
    );
    assert!(
        !wait_lines[0].contains(&format!("PID: {holder2}")),
        "the second episode must not print a second wait line: {}",
        wait_lines[0],
    );

    let notifications = fs::read_to_string(&notify_log).unwrap_or_default();
    let count = notifications
        .lines()
        .filter(|line| !line.is_empty())
        .count();
    assert_eq!(
        count, 1,
        "one notification is expected across both episodes: {notifications}",
    );
    assert!(
        notifications.contains(&format!("PID: {holder1}")),
        "the notification must name the first holder's PID: {notifications}",
    );

    let _ = fs::remove_dir_all(&dir);
}

/// Wait for a child to finish, then collect its output, failing the test if it
/// overruns the window instead of hanging the suite.
fn wait_for_output(mut child: Child, window: Duration) -> std::process::Output {
    let deadline = Instant::now() + window;
    while Instant::now() < deadline {
        if child.try_wait().expect("poll the child").is_some() {
            return child.wait_with_output().expect("collect the output");
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    let _ = child.kill();
    let _ = child.wait();
    panic!("the child did not finish inside {window:?}");
}
