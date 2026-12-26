/*
 * SPDX-License-Identifier: BSD-3-Clause
 *
 * Copyright (c) 1980, 1988, 1993
 *	The Regents of the University of California.  All rights reserved.
 *
 * Redistribution and use in source and binary forms, with or without
 * modification, are permitted provided that the following conditions
 * are met:
 * 1. Redistributions of source code must retain the above copyright
 *    notice, this list of conditions and the following disclaimer.
 * 2. Redistributions in binary form must reproduce the above copyright
 *    notice, this list of conditions and the following disclaimer in the
 *    documentation and/or other materials provided with the distribution.
 * 3. Neither the name of the University nor the names of its contributors
 *    may be used to endorse or promote products derived from this software
 *    without specific prior written permission.
 *
 * THIS SOFTWARE IS PROVIDED BY THE REGENTS AND CONTRIBUTORS ``AS IS'' AND
 * ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT LIMITED TO, THE
 * IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR A PARTICULAR PURPOSE
 * ARE DISCLAIMED.  IN NO EVENT SHALL THE REGENTS OR CONTRIBUTORS BE LIABLE
 * FOR ANY DIRECT, INDIRECT, INCIDENTAL, SPECIAL, EXEMPLARY, OR CONSEQUENTIAL
 * DAMAGES (INCLUDING, BUT NOT LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS
 * OR SERVICES; LOSS OF USE, DATA, OR PROFITS; OR BUSINESS INTERRUPTION)
 * HOWEVER CAUSED AND ON ANY THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT
 * LIABILITY, OR TORT (INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY
 * OUT OF THE USE OF THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF
 * SUCH DAMAGE.
 */

//! leave [[+]hhmm]
//!
//! Reminds you when you have to leave.
//! Leave prompts for input and goes away if you hit return.
//! It nags you like a mother hen.
//!
//! Rust port of the FreeBSD/macOS `leave(1)`.

use std::ffi::CStr;
use std::io::{self, BufRead, Read, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::net::UnixStream;
use std::process::exit;
use std::thread::sleep;
use std::time::{Duration, Instant};

const MINUTE: u32 = 60;
const HOUR: u32 = 60 * MINUTE;
const FIVE_MINUTES: u32 = 5 * MINUTE;

/// `date(1)` format. `%+` is a BSD extension, so spell it out elsewhere.
#[cfg(any(target_vendor = "apple", target_os = "freebsd"))]
const DATE_FORMAT: &CStr = c"%+";
#[cfg(not(any(target_vendor = "apple", target_os = "freebsd")))]
const DATE_FORMAT: &CStr = c"%a %b %e %H:%M:%S %Z %Y";

/// When to leave, as given by the user.
#[derive(Debug, PartialEq, Eq)]
enum LeaveTime {
    /// `+hhmm`: this many seconds from now.
    In(u32),
    /// `hhmm`: the next time a 12-hour clock shows this time.
    At { hour: u32, minute: u32 },
}

impl LeaveTime {
    /// Parses `[+]hhmm`, returning `None` if it is malformed.
    ///
    /// As in the C version, the last two digits are the minutes, any digits
    /// before them are the hours, and no digits at all means `0000`.
    fn parse(input: &[u8]) -> Option<Self> {
        let (relative, digits) = match input.strip_prefix(b"+") {
            Some(rest) => (true, rest),
            None => (false, input),
        };

        let mut hhmm: u32 = 0;
        for &c in digits {
            if !c.is_ascii_digit() {
                return None;
            }
            hhmm = hhmm.checked_mul(10)?.checked_add(u32::from(c - b'0'))?;
        }
        let (hour, minute) = (hhmm / 100, hhmm % 100);

        if minute > 59 {
            None
        } else if relative {
            let secs = hour.checked_mul(HOUR)?.checked_add(minute * MINUTE)?;
            Some(Self::In(secs))
        } else if hour > 23 {
            None
        } else {
            Some(Self::At { hour, minute })
        }
    }

    /// Resolve the alarm to an epoch timestamp and a delay from the same sample.
    fn resolve(&self, now: libc::time_t) -> io::Result<(libc::time_t, u32)> {
        match *self {
            Self::In(secs) => Ok((add_seconds(now, secs)?, secs)),
            Self::At { hour, minute } => next_local_match(now, hour, minute, local_time),
        }
    }
}

fn usage() -> ! {
    eprintln!("usage: leave [[+]hhmm]");
    exit(1);
}

fn now() -> libc::time_t {
    // SAFETY: time() accepts a null pointer.
    unsafe { libc::time(std::ptr::null_mut()) }
}

fn local_time(time: libc::time_t) -> io::Result<libc::tm> {
    // SAFETY: `time` is valid for the call. The static buffer localtime()
    // returns is copied at once, and this program is single-threaded.
    unsafe { libc::localtime(&time).as_ref().copied() }.ok_or_else(io::Error::last_os_error)
}

fn add_seconds(time: libc::time_t, secs: u32) -> io::Result<libc::time_t> {
    // time_t may have only 32 bits.
    #[allow(clippy::unnecessary_fallible_conversions)]
    libc::time_t::try_from(secs)
        .ok()
        .and_then(|secs| time.checked_add(secs))
        .ok_or_else(|| io::Error::other("time is too far in the future"))
}

fn next_local_match(
    now: libc::time_t,
    hour: u32,
    minute: u32,
    to_local: impl Fn(libc::time_t) -> io::Result<libc::tm>,
) -> io::Result<(libc::time_t, u32)> {
    // Walk forward in elapsed time so repeated local minutes are visited in
    // order and skipped minutes are never chosen. Allow for a skipped date.
    let mut delay = 1;
    while delay <= 48 * HOUR {
        let when = add_seconds(now, delay)?;
        let local = to_local(when)?;
        if local.tm_hour as u32 % 12 == hour % 12 && local.tm_min as u32 == minute {
            // A transition can land between minute boundaries. Check the
            // start of this minute before accepting it as a future match.
            let start_delay = delay.saturating_sub(local.tm_sec as u32);
            if start_delay > 0 && local.tm_sec < 60 {
                let start = add_seconds(now, start_delay)?;
                if local.tm_sec == 0 {
                    return Ok((start, start_delay));
                }
                let boundary = to_local(start)?;
                if boundary.tm_hour == local.tm_hour
                    && boundary.tm_min == local.tm_min
                    && boundary.tm_sec == 0
                {
                    return Ok((start, start_delay));
                }
            }
        }
        delay += MINUTE.saturating_sub(local.tm_sec as u32).max(1);
    }
    Err(io::Error::other("no matching local alarm time"))
}

fn format_time(time: libc::time_t) -> io::Result<Vec<u8>> {
    const MAX_BUFFER_SIZE: usize = 1024 * 1024;
    let tm = local_time(time)?;
    let mut buf = vec![0u8; 128];
    loop {
        // SAFETY: the pointer and length describe `buf`, the format is
        // NUL-terminated, and `tm` came from localtime().
        let len = unsafe {
            libc::strftime(
                buf.as_mut_ptr().cast(),
                buf.len(),
                DATE_FORMAT.as_ptr(),
                &tm,
            )
        };
        if len != 0 {
            buf.truncate(len);
            return Ok(buf);
        }
        // The format includes literal spaces, so a valid date is never empty.
        if buf.len() == MAX_BUFFER_SIZE {
            return Err(io::Error::other("could not format the alarm time"));
        }
        buf.resize(buf.len() * 2, 0);
    }
}

/// Prompts for a time. `None` means the user just hit return (or EOF).
fn prompt() -> io::Result<Option<Vec<u8>>> {
    let mut stdout = io::stdout();
    stdout.write_all(b"When do you have to leave? ")?;
    stdout.flush()?;

    let mut line = Vec::new();
    io::stdin().lock().read_until(b'\n', &mut line)?;
    if line.last() == Some(&b'\n') {
        line.pop();
    }
    Ok((!line.is_empty()).then_some(line))
}

/// Forks: the parent reports the alarm and returns, the child does the nagging.
fn set_alarm(when: libc::time_t, secs: u32, started: Instant) -> io::Result<()> {
    let when = format_time(when)?;
    let (mut parent, mut child) = UnixStream::pair()?;

    // SAFETY: the process is single-threaded, so the child may carry on
    // running arbitrary code.
    match unsafe { libc::fork() } {
        -1 => Err(io::Error::last_os_error()),
        0 => {
            drop(parent);
            // EOF means the parent could not confirm the alarm.
            if child.read_exact(&mut [0]).is_err() {
                exit(0);
            }
            drop(child);
            // An error means we've lost the terminal, so just go away.
            let wait_until = |offset| {
                sleep(Duration::from_secs(offset).saturating_sub(started.elapsed()));
            };
            let _ = nag(secs, wait_until, io::stdout());
            exit(0);
        }
        pid => {
            drop(child);
            let mut message = b"Alarm set for ".to_vec();
            message.extend(when);
            message.extend(format!(". (pid {pid})\n").bytes());
            let mut stdout = io::stdout().lock();
            let result = stdout
                .write_all(&message)
                .and_then(|()| stdout.flush())
                .and_then(|()| parent.write_all(&[1]));
            drop(parent);
            if result.is_err() {
                // EOF releases the child. Reap it before returning the error.
                // SAFETY: pid is our child and a null status pointer is valid.
                while unsafe { libc::waitpid(pid, std::ptr::null_mut(), 0) } == -1 {
                    if io::Error::last_os_error().kind() != io::ErrorKind::Interrupted {
                        break;
                    }
                }
            }
            result
        }
    }
}

fn nag(secs: u32, mut wait_until: impl FnMut(u64), mut stdout: impl Write) -> io::Result<()> {
    let due = u64::from(secs);

    if secs >= FIVE_MINUTES {
        wait_until(due - u64::from(FIVE_MINUTES));
        stdout.write_all(b"\x07\x07You have to leave in 5 minutes.\n")?;
    }

    if secs >= MINUTE {
        wait_until(due - u64::from(MINUTE));
        stdout.write_all(b"\x07\x07Just one more minute!\n")?;
    }

    for minute in 0..10 {
        wait_until(due + minute * u64::from(MINUTE));
        stdout.write_all(b"\x07\x07Time to leave!\n")?;
    }

    stdout.write_all(b"\x07\x07That was the last time I'll tell you.  Bye.\n")
}

fn run() -> io::Result<()> {
    // SAFETY: called before anything else, with a NUL-terminated string.
    if unsafe { libc::setlocale(libc::LC_TIME, c"".as_ptr()) }.is_null() {
        eprintln!("leave: setlocale: {}", io::Error::last_os_error());
    }

    let mut args = std::env::args_os().skip(1);
    let input = match (args.next(), args.next()) {
        (None, _) => match prompt()? {
            Some(line) => line,
            None => return Ok(()),
        },
        (Some(arg), None) => arg.as_bytes().to_vec(),
        (Some(_), Some(_)) => usage(),
    };
    let Some(leave_time) = LeaveTime::parse(&input) else {
        usage()
    };

    let started = Instant::now();
    let (when, secs) = leave_time.resolve(now())?;
    set_alarm(when, secs, started)
}

fn main() {
    if let Err(err) = run() {
        eprintln!("leave: {err}");
        exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(hour: u32, minute: u32) -> LeaveTime {
        LeaveTime::At { hour, minute }
    }

    #[test]
    fn parses_absolute_times() {
        assert_eq!(LeaveTime::parse(b"1730"), Some(at(17, 30)));
        assert_eq!(LeaveTime::parse(b"930"), Some(at(9, 30)));
        assert_eq!(LeaveTime::parse(b"5"), Some(at(0, 5)));
        assert_eq!(LeaveTime::parse(b""), Some(at(0, 0)));
    }

    #[test]
    fn parses_relative_times() {
        assert_eq!(LeaveTime::parse(b"+0130"), Some(LeaveTime::In(5400)));
        assert_eq!(LeaveTime::parse(b"+4800"), Some(LeaveTime::In(48 * HOUR)));
        assert_eq!(LeaveTime::parse(b"+"), Some(LeaveTime::In(0)));
    }

    #[test]
    fn rejects_bad_times() {
        for bad in [
            "2400",
            "1260",
            "+0060",
            "12:30",
            "-5",
            "++5",
            " 5",
            "abc",
            "99999999999",
            "+400000000",
        ] {
            assert_eq!(LeaveTime::parse(bad.as_bytes()), None, "{bad}");
        }
    }

    // Convert a synthetic epoch to a clock with an optional offset change.
    fn clock_at(time: libc::time_t, offset: i32) -> io::Result<libc::tm> {
        let local = (i128::from(time) + i128::from(offset)).rem_euclid(24 * i128::from(HOUR));
        // SAFETY: Zero initializes the scalar fields and the optional zone pointer.
        let mut tm: libc::tm = unsafe { std::mem::zeroed() };
        tm.tm_hour = (local / 3600) as i32;
        tm.tm_min = (local / 60 % 60) as i32;
        tm.tm_sec = (local % 60) as i32;
        Ok(tm)
    }

    #[test]
    fn waits_until_next_match_on_12_hour_clock() {
        for (now, hour, minute, expected) in [
            (17 * HOUR, 17, 30, 30 * MINUTE),
            (17 * HOUR, 5, 30, 30 * MINUTE),
            (5 * HOUR, 17, 30, 30 * MINUTE),
            (11 * HOUR + 45 * MINUTE, 1, 15, 90 * MINUTE),
            (24 * HOUR - MINUTE, 0, 0, MINUTE),
            (9 * HOUR, 9, 0, 12 * HOUR),
            (9 * HOUR + 59, 9, 1, 1),
        ] {
            let now = add_seconds(0, now).unwrap();
            let (when, delay) =
                next_local_match(now, hour, minute, |time| clock_at(time, 0)).unwrap();
            assert_eq!(when, add_seconds(now, expected).unwrap());
            assert_eq!(delay, expected);
        }
    }

    #[test]
    fn resolves_skipped_and_repeated_local_minutes() {
        let spring = |time| clock_at(time, if time >= 7200 { 3600 } else { 0 });
        assert_eq!(next_local_match(5400, 3, 30, spring).unwrap(), (9000, 3600));
        assert_eq!(
            next_local_match(5400, 2, 30, spring).unwrap(),
            (48600, 43200)
        );

        let fall = |time| clock_at(time, if time >= 7200 { -3600 } else { 0 });
        assert_eq!(next_local_match(1800, 2, 30, fall).unwrap(), (12600, 10800));
        assert_eq!(next_local_match(1800, 1, 30, fall).unwrap(), (5400, 3600));
        assert_eq!(next_local_match(5400, 1, 30, fall).unwrap(), (9000, 3600));
    }

    #[test]
    fn relative_wait_ignores_the_clock() {
        assert_eq!(LeaveTime::In(600).resolve(1800).unwrap(), (2400, 600));
    }

    #[test]
    fn schedules_warnings_and_reminders_at_their_deadlines() {
        for (delay, warning_times, warnings) in [
            (0, &[][..], ""),
            (1, &[][..], ""),
            (59, &[][..], ""),
            (60, &[0][..], "\x07\x07Just one more minute!\n"),
            (299, &[239][..], "\x07\x07Just one more minute!\n"),
            (
                300,
                &[0, 240][..],
                "\x07\x07You have to leave in 5 minutes.\n\x07\x07Just one more minute!\n",
            ),
        ] {
            let mut times = Vec::new();
            let mut output = Vec::new();
            nag(delay, |time| times.push(time), &mut output).unwrap();

            let mut expected_times = warning_times.to_vec();
            expected_times.extend((0..10).map(|minute| u64::from(delay) + minute * 60));
            assert_eq!(times, expected_times, "delay {delay}");

            let mut expected_output = warnings.to_owned();
            expected_output.push_str(&"\x07\x07Time to leave!\n".repeat(10));
            expected_output.push_str("\x07\x07That was the last time I'll tell you.  Bye.\n");
            assert_eq!(output, expected_output.as_bytes(), "delay {delay}");
        }
    }
}
