# Receiving with `alchemydrop get`

`alchemydrop get` downloads a whole share (or part of one) from the sender's link. Unlike a browser it uses several
connections at once, splits large files into parts, survives network drops and `kill -9`, and checks every file's
SHA-256 against the sender before it is put in place.

```
alchemydrop get '<link>' [-o DIR] [--path VPATH] [--parallel N] [--segments N] [--segment-min SIZE]
                [--password] [--no-verify] [--overwrite] [--dry-run] [--json] [--quiet]
                [--insecure-accept-any-cert] [--hash-timeout DURATION]
```

Quote the link: it contains `#` and, for HTTPS shares, `&`.

## Typical use
```
alchemydrop get 'https://192.168.1.20:47800/s/Xk3d9QaP#k=...&fp=...' -o ~/Downloads/project
```
* `--path docs/specs` downloads one folder or file of the share.
* `--dry-run` lists what would be downloaded and writes nothing.
* `--parallel` (default 8) is the number of connections; `--segments` (default 4) is how many parts one large file is
  split into, and only files of at least `--segment-min` (default 64MiB) are split.
* If the share has a password you are asked for it (hidden input). `--password` asks up front; in a script, pipe the
  password on stdin together with `--password`.

## Stopping and resuming
Run the same command again. Finished files are skipped, partial files continue where their last checkpoint was
(`<name>.alchemydrop-part` plus `<DIR>/.alchemydrop/<share id>.json`). A part counts as done only after its bytes
were flushed to disk, so a power cut or `kill -9` costs at most a few MiB. If the sender's file changed in the
meantime, that file starts over and a warning is printed.

## What is written, and what is refused
* Nothing is ever written outside the output directory. Absolute paths, `..`, and characters that are illegal on your
  system (`:` and Windows reserved names) are replaced with `_` and listed in the summary.
* Symbolic links are never created or followed.
* An existing file that `alchemydrop` did not download is left alone and counted as failed; pass `--overwrite` to
  replace it.
* After downloading, each file is compared with the SHA-256 the sender computes. On a mismatch the file is fetched
  once more, then reported as failed. `--no-verify` skips this (faster for very large files on a trusted network).

## Exit codes
| Code | Meaning |
|---|---|
| 0 | everything downloaded |
| 1 | runtime error (network, disk) |
| 2 | usage error (bad link, missing fingerprint, bad option) |
| 5 | the certificate does not match the fingerprint in the link |
| 6 | authentication failed (wrong or missing password, bad token) |
| 7 | some files failed, the rest arrived |

## Scripts
`--json` prints one JSON object per line on stdout (`file_started`, `file_done`, `file_skipped`, `file_failed`, `summary`, ...) and
keeps the progress bars off. Secrets (the token and the password) are never printed.

## HTTP and HTTPS
Plain HTTP links work, with a one-line warning that the transfer is unencrypted (hide it with `--quiet`). For HTTPS
links see [tls.md](tls.md).
