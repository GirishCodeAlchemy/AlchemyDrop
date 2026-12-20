# ADR 0006 — File names that are not valid UTF-8

- Status: accepted (M8)
- Date: 2026-12-19

## Context
A Linux file name is any byte string without `/` and NUL. M1 skipped names that are not valid UTF-8 ("revisited in
M8"), so such files were silently missing from listings, ZIPs and manifests. The virtual path (vpath) is UTF-8 text
that travels through JSON, URLs and browsers, so raw bytes cannot be put into it. macOS refuses such names
(`EILSEQ`), which means this only matters on Linux, but the code path must exist everywhere.

## Decision
Every on-disk name has two forms:

* **vpath component** (`vfs::names::encode`): the name itself when it is valid UTF-8 and does not contain the escape
  character; otherwise every byte that is not part of valid UTF-8 is written as `U+FDD0` followed by two lower-case hex
  digits. A literal `U+FDD0` in a valid name is escaped as the three bytes of its UTF-8 form, so the mapping is
  injective. `U+FDD0` is a Unicode noncharacter: real file names practically never contain it, and macOS cannot store it.
* **display name** (`vfs::names::display`): lossy UTF-8 (`U+FFFD` for bad bytes). Listings, search results, the
  download file name and the ZIP name of a *valid* name are unchanged.

`vfs::resolve` decodes each component back to the exact `OsString` and only accepts the **canonical** encoding
(`encode(decode(c)) == c`). That one rule closes the obvious attacks: an escaped `/` (`U+FDD0 2f`), an escaped `.`
(`U+FDD0 2e`, to dodge the dot-file rule), an escaped NUL, escapes that spell valid text, upper-case hex, truncated
escapes. The hidden/junk policy (`is_shareable`) is applied to the **decoded** name; invalid bytes can never be a dot,
a control character or part of a junk name, so applying it to the lossy text is exact.

The share root alias is plain display text (it is never decoded; the root is found through its canonical path), with the
usual ` (2)` suffix on collisions.

Other consumers:

* **Search** matches the display name; the index keeps vpath components and sorts/binary-searches on them.
* **Listings** sort by display name, then by vpath, so two names that look alike never reorder between pages.
* **ZIP** entry names use `%XX` for each invalid byte (`caf%E9.txt`), not `U+FFFD`: two names that differ only in their
  bad bytes would otherwise collapse into duplicate archive entries. Valid names are unchanged.
* **`alchemydrop get`** receives the vpath in the manifest, fetches with it, and saves under `%XX` too
  (`client::sanitize`); macOS/Windows cannot store the raw bytes, and `U+FDD0` is refused by macOS. Literal noncharacters
  become `_`.
* The access log records the vpath as received, so it may contain the escape character.

## Alternatives considered
* Percent-encoding invalid bytes (`%E9`): ambiguous with real names containing `%E9` unless every `%` is escaped,
  which would change the vpath of very common names (`100%.txt`).
* Skipping such files (v1.0 behaviour): silent data loss for a receiver.
* Failing the share when one is found: a single odd file would block the whole folder.
* Lossy names only: not reversible, two files could not be told apart and could not be served.

## Consequences
* `Entry.name` is for people and `Entry.vpath` is for machines; front-ends must keep using `vpath` for requests (the
  web UI already does).
* A name differing only in invalid bytes from another shows up twice with the same display name. Acceptable and honest.
* Case-sensitive siblings (`Report.txt`, `report.txt`) are separate entries and separate ZIP entries; a macOS/Windows
  receiver extracting the ZIP may see one overwrite the other (documented in the troubleshooting guide).
* Verified on macOS only through the pure codec tests (unit and property tests), the "hostile spelling" tests and the
  client sanitiser; the end-to-end tests that create real non-UTF-8 files run on Linux CI only (they skip on macOS).
