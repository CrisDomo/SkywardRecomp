# Frozen-oracle corpus

20 synthetic packages (no game data) plus the exact behaviour of the former Python extractor
(`tools/extract.py` at `911db0c3`, since deleted) on them. `../corpus.rs` replays every case.

Per case directory:

- `inputs/` the package(s) and `fixture.keys` (synthetic keys); mtimes are reset to `mtime` before each replay.
- `data/` the fixture "expected hashes" DATA dir handed to the extractor (`SKYWARDEXTRACT_DATA`); an absent dir is empty.
- `case.txt` flags (`flat`, `success`, refusal `reason`), input names, and one `run N update U tamper T` line per run
  into the same `--work` dir (reuse, stale-purge and tamper paths).
- `golden/runN.txt` the oracle's `exit`, `stdout` lines, then `file <sha256> <path>` for every output file on success or
  `shape <dir|file> <path>` on refusal (partial-file bytes are deliberately not compared), and `data <sha256> <path>` for the
  DATA dir afterwards. Input directory paths are normalised to `@IN@` before hashing (the manifest records the source path).

The corpus was generated once by driving the Python oracle over the builders of the old `tools/test_extract_parity.py`;
the generator was a throw-away script and is not kept. One later edit: the RomFS progress line lost its "pure Python"
wording in both the extractor and the goldens. To change expected behaviour deliberately, edit the golden and say why in
the commit. `extract_current_check.c` is the launcher C-header check compiled by `../extract_current.rs`.
