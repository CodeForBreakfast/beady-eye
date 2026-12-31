# `bdi` in Blood, the trial slice

`bdi --json` and the scrollable tree, written in Blood, to say what the language and its standard library offer a program like `bdi`. It copies `bdi` as it stands at `6eb70d5d` and is not meant for use.

**State:** both are written. They pass the whole of [the comparison](../../docs/compared-with-bdi.md), 33 tests over three sizes, and so does a build under Blood's address sanitiser. The slice has 772 tests of its own, which cover what `bdi`'s tests cover in the same code. [What they leave out](#what-bdi-tests-and-this-does-not) is listed below.

## Building it

```console
$ cd trial/blood-slice
$ blood build bdi.main -o ./bdi
$ blood test --all-reaching
```

It needs `blood 0.0.28 (#de7e0ab5, store vintage #b6a0044a)`. It takes no packages beside the standard library.

The tests in `main_tests.blood` and `whole_tests.blood` run the built program, so build it first. They run `./bdi`, or the program that `BDI_BUILT` names.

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
| `grid/` | 313 | 139 |
| `terminal/` | 192 | 41 |
| Everything else | 8876 | 10685 |

## Where it differs from `bdi`

- **It takes no reports from the mouse.** Nothing the slice does answers a click or the wheel.
- **It works out every row again whenever it draws,** where `bdi` keeps the rows it can. The terminal is still sent only the cells that changed.
- **It wakes when an age changes on a row too narrow to show it,** where `bdi` waits for the next age it draws.
- **A `PATH` entry that means something else in each process, such as `/proc/self/cwd`, is looked in from the wrong directory.** The slice looks for a program before it starts the child, so it reads the entry as its own. A program held only there is not found.

## What `bdi` tests and this does not

| What `bdi` tests | Why there is no test here |
|---|---|
| A tree drawn from a root that is not there | `Tree.found` is `None`, so there is no bead to draw |
| A tree filtered twice | `Tree.is_shown` answers from the tree and keeps nothing |
| An area too small for a line, or a line drawn over several rows | `Line.draw` takes one row |
| Cells whose width the terminal is told | The second cell of a wide character is `Shown.Covered` |
| Failures and statuses worded with details they do not have | `Failure.Auth` holds no text, and only `Status.Other` holds a word |
| How each kind of failure maps to another | There is one `Failure` type |
| Times and waits past the end of what can be counted | `Duration` holds them, and the config caps a wait at a century |
| Trees copied where they should be kept | The trees seen are passed with `move`, so the old ones are gone |
| Which project a tree is of, by name alone | `Tree.project` is a `ProjectAt`, a position in the config |
| How often work is done again | The slice does not count it, and keeps no rows between draws |
| The terminal put back after a panic | Blood does not unwind, so there is no hook to test |
| The program's name as its child sees it | The standard library cannot set it |
| The mouse, focus, panes of the herdr app, and a config edited while it runs | Not in the slice |
| `bdi`'s own test helpers, and a search of its source | Rust's own plumbing |

## Log

### Compiler bugs and memory faults

None. The address sanitiser reported nothing over the 772 tests or the 33 comparisons.

It does see faults in Blood's own buffers. In a program apart from this one, a read of a `Vec` already freed was reported, and so was a read past the end of the memory allocated for one. A read past the `Vec`'s length and still inside that memory was not, because Blood allocates a little more than was asked for.

### Faults the slice's own tests found

The comparison passed with every one of these in place. Each is fixed.

**Reading the trackers and the agents**

- A clock put back did not draw the screen again.
- An agent session that did not answer hid every claim written since its last listing, even where no look had passed the claim over.
- A claim with nobody on it was raised over one session's old listing, where another session had been listed afresh.
- A session that did not answer, or herdr failing, took away the trees that only its panes named, before their project was next read.
- A project was not read again when a pane came to name another bead.

**The loop**

- The next look was timed from the last answer, and not from when it was asked for or when the listing fell due.
- No look was taken after the clock was put back.
- A second look could be asked for while one was out.
- A project whose answer had grown old was marked up to a minute late.
- The screen was drawn again for project lines that were not on it.
- A key at the prompt that changed nothing drew the screen again.
- A project that a look had read, while its own read was out, was asked for twice.

**Running a command**

- A command was over when its child exited, so what a helper printed afterwards was lost.
- A command with a deadline had a process group of its own, so an interrupt typed at `bdi` did not reach it.
- A loop of links on the `PATH`, or a directory it may not enter, was passed over without saying so. An argument holding a NUL could read as a program that is not installed.
- A script found through a relative `PATH` entry was told an absolute path as its own.

**Reading what is written down**

- An answer that was not text did not say which read it answered. A number or a boolean of the wrong type was reported without its type, and a priority out of range as a wrong type.
- A project's key written after its `[[projects.badges]]` was reported as a missing path.
- A `.git` or `.envrc` that links to nothing counted as there.
- A relative path was folded wrongly where `..` went past its start.

**Writing the JSON**

- `--json` was killed by `SIGPIPE` when its reader had gone, where `bdi` ends with status 0. A Rust program ignores that signal from the start, and a Blood program has to ask, with `std.sys.ignore_sigpipe_scoped`.

### Missing from the standard library

- **No TOML reader.** Written here.
- **No regular expressions.** Written here.
- **No way to choose a child's `argv[0]`.** `bdi` finds a program on the child's own `PATH` and starts it under its bare name. Here it is started under the path it was found at, so a program that prints its own name prints that. Not resolved.
- **`std.sys.run_bytes` ends with the child, and not with its output.** What a helper prints later is dropped. It also gives a child with a deadline a process group of its own, with no option not to. Resolved by reading a `std.sys.spawn_io` child until its output closes.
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
