# provider marks

`harness provider out` and `harness provider back` each append one row to a marks file, so a later reader can tell that a provider reached its usage limit and when it came back. The verbs call no provider, and no provider name stands in the code; a later ticket adds the verb that reads the file.

## Synopsis

```
harness provider out --marks <abs file> --provider <name> --until <YYYY-MM-DDTHH:MM:SSZ|unknown> --code <token> [--now-ms <n>]
harness provider back --marks <abs file> --provider <name> [--now-ms <n>]
```

| Flag | Meaning |
|---|---|
| `--marks` | absolute path of the marks file; a missing file is made, a missing folder is not |
| `--provider` | a provider name: 1 to 16 bytes, a lowercase ASCII letter, then lowercase ASCII letters or digits |
| `--until` | `out` only: `unknown`, or a real UTC second written `YYYY-MM-DDTHH:MM:SSZ`, after now and at most 8 days after now |
| `--code` | `out` only: 1 to 16 of `a-z`, `0-9` and `-`, not starting with `-` |
| `--now-ms` | the clock in epoch milliseconds, digits, at most 253401609599000; the system clock when absent |

## Rows

Each call appends one line under the exclusive lock of the file, and earlier rows are not judged. With `--now-ms 1794873600000`:

```
{"v":1,"kind":"out","ts_ms":1794873600000,"provider":"aa","until":"2026-11-17T12:00:00Z","code":"1308"}
{"v":1,"kind":"back","ts_ms":1794873600000,"provider":"aa"}
```

Exit 0 prints `provider=<name> mark=out until=<t> code=<c>` or `provider=<name> mark=back`.

## Exit codes

| exit | meaning | stdout | stderr |
|---|---|---|---|
| 0 | the row is written | the line | empty |
| 2 | usage: another verb, a missing, repeated or unknown flag, a relative `--marks`, a bad `--provider`, `--code`, `--until` or `--now-ms` | empty | `harness: error: <what is wrong>`, then the two usage lines |
| 3 | the marks file is refused: a link (a broken one too), a folder or another file that is not regular, a file that cannot be opened, a missing folder, a last line with no line end | empty | `harness: provider <verb> refused: marks file: <cause>` |

Nothing is written on exit 2 and 3.
