# ysfx patches

`ysfx-source-budget.patch` applies to the ysfx commit pinned by
`scripts/fetch-ysfx.sh`. It bounds the source text one load reads:

- per source file: 1 MiB, for the entry script and each import;
- per load: 8 MiB total across the entry and its imports;
- non-regular sources (directories, FIFOs, devices) are rejected from the opened
  descriptor.

Sources are opened nonblocking and checked with `fstat` on the same descriptor
before the parser reads, so a FIFO cannot block the load and a path swap cannot
change the type after the check. The read limit is applied to bytes actually
read, not only to the size reported by `stat`, so a source that lies about its
size still cannot retain more than the cap. Symlinks to regular files are
followed, and import resolution and dedup behavior are unchanged.

`ysfx-unused-parser-counter.patch` removes an unread error counter from the
pinned WDL parser. The parser still reports syntax errors through its existing
error handler.

`scripts/fetch-ysfx.sh` and `crates/otozane-plugins/build.rs` apply both patches
idempotently. Keep changes to the fetched tree in the tracked patches.
