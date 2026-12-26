# 0094. Bound the native file, shell and Code Mode tools

Status: Accepted
Date: 2026-12-26
Decision maker: Kaleb, who delegated this review to Claude

## Context

A failed `write` or `edit` left the file cut off. `read` loaded a file of any size and could wait forever on a named pipe. The model could not limit a shell command's time, and stopping one missed children that had left its process group. A Code Mode script could use all memory.

## Decision

- `write` and `edit` write a temporary file beside the target, flush it and rename it. They write in place, and put the original back on failure, when a rename would lose something: several names for one file, another owner or group, or a directory that takes no new files. A read-only file still refuses.
- `read` and `edit` refuse files over 10 MiB and suggest the shell. All file tools refuse anything that is not a regular file.
- The shell takes an optional `timeout_seconds`. There is no default, because long builds are normal. A timeout returns the output so far.
- A cancel or timeout also stops the command's descendants, found through parent links.
- Each Code Mode script gets 256 MiB of memory.

## Consequences

A rename drops extended attributes and access lists. A process that detaches fully (double fork) is not found and keeps running; the shell documentation says so. The directory is not flushed after a rename, so a power loss can still undo the latest write.

Checks: the tests in `src/tools/files.rs`, `src/tools/shell.rs` and `src/tools/codemode.rs`.
