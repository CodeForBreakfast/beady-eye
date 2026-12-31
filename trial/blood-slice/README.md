# `bdi` in Blood, the trial slice

`bdi --json` and the scrollable tree, written in Blood, to say what the language and its standard library offer a program like `bdi`. It copies `bdi` as it stands at `6eb70d5d` and is not meant for use.

**State:** `--json` and `--json --all` are written and pass their part of [the comparison](../../docs/compared-with-bdi.md) at every size. The tree is not written yet. Nothing has run under the address sanitiser yet.

## Building it

```console
$ cd trial/blood-slice
$ blood build bdi.main -o ./bdi
$ blood test
```

It needs `blood 0.0.28 (#de7e0ab5, store vintage #b6a0044a)`. It takes no package beside the standard library.

## What it reads of a config

`[[projects]]`, `[[badges]]`, `[row]`, `[join]`, `[anomalies]`, `[roots]`, `[bd]`, `[tui]` and `[dolt]`. Every other table is refused as an unknown setting, and so are these:

- `[tui] tail_refresh_millis` and `wheel_notch_lines`
- `[bd] writable_metadata`
- `[anomalies] unwatched`
- a project's `serve` and `events_journal`

## Written here for want of it in the standard library

Each is a module of its own, so that its lines can be counted apart. The packages named come with Blood 0.0.28, and this slice does not use them.

| Module | What it is | Package a full port could take |
|---|---|---|
| `toml/` | A reader for the TOML a config uses | `toml` |
| `pattern/` | Regular expressions, for `[[badges]]` | `regex` |
| `grid/` | Colours so far, and the cells of the screen to come | `tui`, or `terminal` beneath it |

**The TOML reader refuses** floats, dates and times, and strings written over several lines. No setting takes the first two. A config that writes a string over several lines reads in `bdi` and not here.

**The matcher follows the syntax of `regex-lite`,** which `bdi` uses. It refuses the flag `R`, and the word boundaries `\<`, `\>` and `\b{start}` with its kin.

## Lines

Counted with `wc -l` over the `.blood` files, tests being the files whose names end in `_tests.blood`.

| Part | Code | Tests |
|---|---|---|
| `toml/` | 449 | 80 |
| `pattern/` | 612 | 69 |
| `grid/` | 65 | 16 |
| Everything else | 4771 | 1054 |

## Log

What stood in the way, in the order it was met.

### Compiler bugs and memory faults

None met so far.

### Missing from the standard library

- **No TOML reader.** Written here.
- **No regular expressions.** Written here.
- **No way to choose a child's `argv[0]`.** `bdi` finds a program on the child's own `PATH` and starts it under its bare name. Here it is started under its full path, so a program that prints its own name prints that. Not resolved.
- **An I/O error keeps its kind and not its number.** `bdi` tells a reader the system's own text, such as `No such file or directory (os error 2)`. Resolved by a table from the kinds back to Linux's numbers.

### Where the language says no

- **No changing an enum's payload in place.** A `match` or an `is` cannot bind part of a value to change it, and a function cannot return a place to change. The TOML reader was first written to grow a tree of tables, and is now a flat list that names its tables by position.
- **A closure type cannot name the failure it raises.** It can only pass on its caller's. The row reader takes closures that return a `Result` instead.
- **A closure that captures cannot be given a name.** It has to be written where it is called, so a helper used twice becomes a function with every capture as a parameter.

### Sound code the borrow checker refuses

The copies pushed here are owned, and the checker still holds them to borrow from `path`:

```blood
fn parts(path: view str) -> Vec<str> {
    let out: Vec<str> = []
    for part in std.text.split_views(path, "/") { out.push(part.to_owned()) }
    out
}
```

Indexing the parts and a list comprehension are refused the same way. Taking `path: str` in place of `view str` is accepted, and that is how it was resolved.
