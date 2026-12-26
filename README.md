# leave

A Rust port of the BSD `leave(1)` command, which reminds you when you have to
leave.

```
leave [[+]hhmm]
```

- `leave 1730` or `leave 530`: remind me at the next 5:30 (12-hour clock)
- `leave +0130`: remind me in an hour and a half
- `leave`: ask for a time; just hit return to cancel

It runs in the background and prints reminders 5 minutes before, 1 minute
before, at the time, and every minute after that until it gives up. To stop it
early, `kill` the pid it prints.

## Install

```
cargo install --path .
```

The man page is `leave.1` (`man ./leave.1`).

## Testing

`cargo test` runs all the tests. CI runs them on macOS (Intel and Apple silicon)
and Linux (x86-64, ARM64, and 32-bit x86 and ARM).
