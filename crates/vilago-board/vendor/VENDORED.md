# What's vendored here, and from where

Every file in `vendor/` is a package's own file, byte for byte, from its npm
tarball. Each was fetched once, by hand. Each tarball was checked against
npm's own `integrity` hash before a file was taken from it. Nothing runs npm
at build or run time, and the gate never fetches: the page joins these files
in like any part (`PARTS` in `src/lib.rs`).

`every_vendored_file_is_the_one_this_table_names` hashes each file against
the table below, and fails on a file the table doesn't list or a row whose
file is gone. To update one, fetch the new tarball, check its integrity, copy
the file, and change its row: the version, the tarball's integrity and the
file's SHA-256.

| File | Package | Version | Path in the package | SHA-256 | Licence |
|---|---|---|---|---|---|
| `tweetnacl.min.js` | tweetnacl | 1.0.3 | `nacl.min.js` | `973cc5733cc7432e30ee4682098f413094f494bccf76a567c23908c5035ddbbc` | Unlicense |
| `preact.umd.js` | preact | 10.29.8 | `dist/preact.umd.js` | `134b77bc803fa38661dc1b1e44e96eb0bb6a1a00edbb96d34dcde421b2e80b06` | MIT |
| `hooks.umd.js` | preact | 10.29.8 | `hooks/dist/hooks.umd.js` | `5c29238e5dc99df306d7f7fff038591a397cfcfabb59f81fbdef43d670aa0566` | MIT |
| `htm.umd.js` | htm | 3.1.1 | `dist/htm.umd.js` | `7a31776e04bd4afde0d4308177d26f377716fcf7e4bd70be590746d6aa594f08` | Apache-2.0 |

The tarballs' npm integrity hashes, as checked on 22 Nov 2026:

- **tweetnacl 1.0.3:** `sha512-6rt+RN7aOi1nGMyC4Xa5DdYiukl2UWCbcJft7YhxReBGQD7OAM8Pbxw6YMo4r2diNEA8FEmu32YOn9rhaiE5yw==`
- **preact 10.29.8:** `sha512-ej2aVZ+vZ8WO7tvlQWRM9N63A0KzF9q4mWJfDUHgYaIofWY9hu74QdnQrjoPMmZi2/nZ5gN0bJCQF49xQqx09Q==`
- **htm 3.1.1:** `sha512-983Vyg8NwUE7JkZ6NmOqpCZ+sh1bKv2iYTlUkzlWmA5JD2acKoxd4KVxbMmxX/85mtfdnDmTFoNKcg5DGAvxNQ==`

**Why these:** Preact 10.29.8 is the newest Preact 10, published on 1 Aug
2026. htm 3.1.1 is htm's newest, from 2022. Both are older than the two weeks
a release must be before we take it. The plan picks Preact 10 (#1869,
`PLAN.md` section 1); 11 is a major version of its own.
