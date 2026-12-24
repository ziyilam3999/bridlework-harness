# provider marks

`harness provider out` and `harness provider back` each append one row to a marks file: `out` for a provider that reached its usage limit, `back` for one that is available again. The verbs call no provider.

## Synopsis

```
harness provider out --marks <abs file> --provider <name> --until <YYYY-MM-DDTHH:MM:SSZ|unknown> --code <token> [--now-ms <n>]
harness provider back --marks <abs file> --provider <name> [--now-ms <n>]
harness provider pick --marks <abs file> --prefer <name> --other <name> [--now-ms <n>]
```

| Flag | Meaning |
|---|---|
| `--marks` | absolute path of the marks file; `out` and `back` make a missing file, `pick` does not; a missing folder is not made |
| `--provider` | a provider name: 1 to 16 bytes, a lowercase ASCII letter, then lowercase ASCII letters or digits |
| `--until` | `out` only: `unknown`, or a real UTC second written `YYYY-MM-DDTHH:MM:SSZ`, after now and at most 8 days after now |
| `--code` | `out` only: 1 to 16 of `a-z`, `0-9` and `-`, not starting with `-` |
| `--now-ms` | the clock in epoch milliseconds, digits, at most 253401609599000; the system clock when absent |
| `--prefer` | `pick` only: the provider to take when it is not out |
| `--other` | `pick` only: the provider taken when `--prefer` is out and it is not; not the same name |

## Rows

A call of `out` or `back` that exits 0 appends one line under the exclusive lock of the file, and earlier rows are not judged by them. With `--now-ms 1794873600000`:

```
{"v":1,"kind":"out","ts_ms":1794873600000,"provider":"aa","until":"2026-11-17T12:00:00Z","code":"1308"}
{"v":1,"kind":"back","ts_ms":1794873600000,"provider":"aa"}
```

`out` exits 0 printing `provider=<name> mark=out until=<t> code=<c>`, `back` printing `provider=<name> mark=back`.

## Pick

`harness provider pick` reads the marks file whole under its exclusive lock, writes nothing and makes no file: a missing file and an empty file hold no marks. A provider is out while one of its `out` rows after its last `back` row has not ended: a known end is over when its second is reached, an unknown end lasts until a `back` row, and rows of another provider change nothing. With the preferred provider in, exit 0 prints `provider=<p> basis=preferred`; with it out and the other in, exit 0 prints `provider=<o> basis=fallback out=<p> until=<t> code=<c>` for its row that ends last (unknown after each known one, on a tie the later row). With both out, exit 8 leaves stdout empty and prints `harness: provider pick: both are out: <p> until=<t> code=<c>, <o> until=<t> code=<c>` on stderr.

## Exit codes

| exit | meaning | stdout | stderr |
|---|---|---|---|
| 0 | `out` or `back`: the row is written; `pick`: the answer | the line | empty |
| 2 | usage: another verb, a missing, repeated or unknown flag, a relative `--marks`, a bad `--provider`, `--code`, `--until` or `--now-ms`; for `pick` a bad `--prefer` or `--other`, or the same name twice | empty | `harness: error: <what is wrong>`, then the three usage lines |
| 3 | the marks file is refused: a link at the last step of the path (a broken one too), a folder or another file that is not regular, a file that cannot be opened, a missing folder, a last line with no line end | empty | `harness: provider <verb> refused: marks file: <cause>` |
| 3 | `pick` also refuses a file over 1048576 bytes, and a line that is not byte for byte what `out` or `back` writes for values they take at its `ts_ms` | empty | `harness: provider pick refused: marks file: the marks file is over 1048576 bytes`, or `harness: provider pick refused: marks file: line <n> is not a marks row` |
| 8 | `pick`: both providers are out | empty | `harness: provider pick: both are out: <p> until=<t> code=<c>, <o> until=<t> code=<c>` |

Exit 2 writes nothing. Exit 3 of `out` or `back` stops before the row's write, or comes from that write or its sync; `pick` writes no row.
