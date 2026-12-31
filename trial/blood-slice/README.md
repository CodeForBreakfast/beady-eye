# `bdi` in Blood, the trial slice

`bdi --json` and the scrollable tree, written in Blood, to say what the language and its standard library offer a program like `bdi`. It copies `bdi` as it stands at `6eb70d5d` and is not meant for use.

**State:** both are written. They pass the whole of [the comparison](../../docs/compared-with-bdi.md), 33 tests over three sizes, and so does a build under Blood's address sanitiser.

## Building it

```console
$ cd trial/blood-slice
$ blood build bdi.main -o ./bdi
$ blood test --all-reaching
```

It needs `blood 0.0.28 (#de7e0ab5, store vintage #b6a0044a)`. It takes no packages beside the standard library.

The tests in `main_tests.blood` run the built program on a terminal of its own, so build it first. They run `./bdi`, or the program that `BDI_BUILT` names.

To run all of it under the address sanitiser:

```console
$ blood build --asan bdi.main -o ./bdi-asan
$ BDI_BUILT=./bdi-asan blood test --asan --all-reaching
```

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
| `grid/` | The cells of the screen, their styles, and sending only what changed | `tui`, or `terminal` beneath it |
| `terminal/` | Telling keys and pasted text apart in what a terminal sends | `terminal` |

**The TOML reader refuses** floats, dates and times, and strings written over several lines. No setting takes the first two. A config that writes a string over several lines reads in `bdi` and not here.

**The matcher follows the syntax of `regex-lite`,** which `bdi` uses. It refuses the flag `R`, and the word boundaries `\<`, `\>` and `\b{start}` with its kin.

## Lines

Counted with `wc -l` over the `.blood` files, tests being the files whose names end in `_tests.blood`.

| Part | Code | Tests |
|---|---|---|
| `toml/` | 449 | 80 |
| `pattern/` | 612 | 69 |
| `grid/` | 313 | 73 |
| `terminal/` | 192 | 41 |
| Everything else | 8645 | 2817 |

## Where it differs from `bdi`

- **It takes no reports from the mouse.** Nothing the slice does answers a click or the wheel.
- **It works out every row again whenever it draws,** where `bdi` keeps the rows it can. The terminal is still sent only the cells that changed.

## Log

### Compiler bugs and memory faults

None. The address sanitiser reported nothing over the 241 tests or the 33 comparisons.

It does see faults in Blood's own buffers. In a program apart from this one, a read of a `Vec` already freed was reported, and so was a read past the end of the memory allocated for one. A read past the `Vec`'s length and still inside that memory was not, because Blood allocates a little more than was asked for.

### Missing from the standard library

- **No TOML reader.** Written here.
- **No regular expressions.** Written here.
- **No way to choose a child's `argv[0]`.** `bdi` finds a program on the child's own `PATH` and starts it under its bare name. Here it is started under its full path, so a program that prints its own name prints that. Not resolved.
- **An I/O error keeps its kind and not its number.** `bdi` tells a reader the system's own text, such as `No such file or directory (os error 2)`. Resolved by a table from the kinds back to Linux's numbers.
- **No signal for a terminal that changes size.** `std.sys.Signals` knows six signals, and `SIGWINCH` is not one. Resolved by asking the size ten times a second, so the slice wakes that often while nothing happens, where `bdi` sleeps.
- **Nothing wakes a thread that waits for a signal or a child process.** Cancelling its scope does not, and leaving the scope waits for it. Resolved by ending the process with `std.os.exit`, which needs the package to be granted `ffi`.
- **No pseudo-terminal.** The tests call the C library's `unlockpt` and `ptsname_r`.

### A signal that went to the wrong thread

A signal ended the program outright, where the tree should have left in its own way with status 0. Linux hands a signal to any thread that does not hold it back, and only threads started after `Signals.open` do. Looking up the projects had already started the pool's threads. The documentation of `Signals` says to open it first, and the compiler does not check that. Resolved by opening it before the projects are looked up.

### Where the language says no

- **No changing an enum's payload in place.** A `match` or an `is` cannot bind part of a value to change it, and a function cannot return a place to change. The TOML reader was first written to grow a tree of tables, and is now a flat list that names its tables by position.
- **A closure type cannot name the failure it raises.** It can only pass on its caller's. The row reader takes closures that return a `Result` instead.
- **A closure that captures cannot be given a name.** It has to be written where it is called, so a helper used twice becomes a function with every capture as a parameter.
- **A closure given to a function that may start threads can use only services that threads share.** `std.sys.Env` is not one, even where the closure runs on the thread that made it. Resolved by reading the environment once, at the start.
- **`std.os.exit` does not say that it never returns.** The code after it is checked as though it ran.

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
