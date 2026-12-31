# `bdi`'s trial slice, in Rust

`bdi --json` and the scrollable tree, cut down from the Rust `bdi` at `6eb70d5d` to a crate that builds and tests on its own. It is there to be measured beside the same slice in other languages, and is not meant for use. The code it keeps is `bdi`'s own and does what `bdi` does.

It passes the whole of [the comparison with `bdi`](../../docs/compared-with-bdi.md), at every size.

## Building it

```console
$ cd trial/rust-slice
$ cargo build --release --locked
$ cargo test --locked
```

The executable is `target/release/bdi`. The release profile is cargo's own, as `bdi`'s is.

## Size

| | |
|---|---|
| Lines of product | 24,969 |
| Lines of tests | 55,454 |
| Packages, normal dependencies | 107 |
| Packages, normal and build dependencies | 110 |
| Packages, with test dependencies too | 113 |
| Packages in `Cargo.lock`, all targets | 233 |

The lines are of Rust, with comments and blank lines in both counts. Much of a file under `src/` is its unit tests, so `count-lines` tells the two apart by the attributes that mark a test:

```console
$ ./count-lines
```

The packages are counted as [the baseline](../baseline/README.md) counts those of the whole of `bdi`, on Linux and with this crate in the count:

```console
$ for edges in normal normal,build normal,build,dev; do
    cargo tree --locked -e "$edges" --prefix none --format '{p}' \
      | sed 's/ (\*)$//; s/ (proc-macro)//' | sort -u | wc -l
  done
$ grep -c '^\[\[package\]\]' Cargo.lock
```

## What it reads of a config

`[[projects]]`, `[[badges]]`, `[row]`, `[join]`, `[anomalies]`, `[roots]`, `[bd]`, `[tui]` and `[dolt]`. Every other table is refused as an unknown setting, and so are these:

- `[tui] tail_refresh_millis` and `wheel_notch_lines`
- `[bd] writable_metadata`
- `[anomalies] unwatched`
- a project's `serve` and `events_journal`

## Where it still speaks as the whole of `bdi` does

- **The first line on stderr** tells a reader to choose a socket with `--socket` or `[changes]`, and the slice takes neither.
- **The keys at the foot** name `?`, which does nothing here.
- **The JSON** keeps the fields a running watcher would fill, as `bdi` writes them where none is running.
