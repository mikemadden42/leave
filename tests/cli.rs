//! Runs the real program, to cover what depends on the platform.

use std::io::{BufRead, BufReader, Read, Write};
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::process::{Command, Stdio};
use std::time::Duration;

fn leave(args: &[&str]) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_leave"));
    command.args(args).env("LC_ALL", "C").env("TZ", "UTC0");
    command
}

fn alarm_confirmation(tz: &str) -> String {
    let mut parent = leave(&["+0130"])
        .env("TZ", tz)
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();

    // Read just one line: the background process keeps the pipe open.
    let mut line = String::new();
    BufReader::new(parent.stdout.take().unwrap())
        .read_line(&mut line)
        .unwrap();
    assert!(parent.wait().unwrap().success());

    let (message, pid) = line
        .strip_suffix(")\n")
        .and_then(|line| line.split_once(". (pid "))
        .unwrap_or_else(|| panic!("unexpected output: {line:?}"));
    let pid: libc::pid_t = pid.parse().unwrap();
    assert!(pid > 0);
    // SAFETY: kill() has no memory-safety requirements. This also checks that
    // the background process exists.
    assert_eq!(unsafe { libc::kill(pid, libc::SIGKILL) }, 0);
    message.to_owned()
}

#[test]
fn sets_an_alarm_in_the_background() {
    let message = alarm_confirmation("UTC0");
    // Such as "Fri Dec 25 21:36:49 UTC 2026".
    let date = message.strip_prefix("Alarm set for ").unwrap();
    let fields: Vec<&str> = date.split_whitespace().collect();
    assert_eq!(fields.len(), 6, "{date}");
    assert_eq!(fields[3].len(), "21:36:49".len(), "{date}");
    assert_eq!(fields[4], "UTC", "{date}");
    assert!(fields[5].parse::<u32>().is_ok(), "{date}");
}

// macOS preserves long POSIX TZ abbreviations in the formatted date.
#[cfg(target_os = "macos")]
#[test]
fn confirms_alarm_with_long_time_zone_name() {
    let zone = "A".repeat(120);
    let message = alarm_confirmation(&format!("<{zone}>0"));
    let date = message.strip_prefix("Alarm set for ").unwrap();
    assert_eq!(date.split_whitespace().nth(4), Some(zone.as_str()));
}

#[test]
fn failed_confirmation_does_not_leave_an_alarm_running() {
    let (stdout, closed) = UnixStream::pair().unwrap();
    drop(closed);
    let (mut errors, stderr) = UnixStream::pair().unwrap();
    errors
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();

    let status = leave(&["+0100"])
        .stdout(OwnedFd::from(stdout))
        .stderr(OwnedFd::from(stderr))
        .status()
        .unwrap();
    assert_eq!(status.code(), Some(1));

    // EOF requires the background child to have closed its inherited stderr.
    let mut message = String::new();
    errors.read_to_string(&mut message).unwrap();
    assert!(message.starts_with("leave: "), "{message:?}");
}

#[test]
fn rejects_bad_arguments() {
    for args in [&["2400"][..], &["abc"], &["+0060"], &["1", "2"]] {
        let output = leave(args).output().unwrap();
        assert_eq!(output.status.code(), Some(1), "{args:?}");
        assert_eq!(output.stdout, b"", "{args:?}");
        assert_eq!(output.stderr, b"usage: leave [[+]hhmm]\n", "{args:?}");
    }
}

#[test]
fn empty_reply_cancels() {
    let mut child = leave(&[])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(b"\n").unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success());
    assert_eq!(output.stdout, b"When do you have to leave? ");
}
