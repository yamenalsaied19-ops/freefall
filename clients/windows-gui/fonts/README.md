# IBM Plex Sans Arabic

The island, the command bar and the drawer set Arabic in IBM Plex Sans Arabic
(Latin stays in Segoe UI Variable). These three files are unmodified copies
from the npm package `@ibm/plex-sans-arabic` 1.1.0
(`fonts/complete/woff2/`), licensed under the SIL Open Font License 1.1
(`OFL.txt`, copied from the package's `LICENSE.txt`). They are not subset or
converted: the OFL reserves the name "Plex" for unmodified fonts.

| File | Weight | SHA-256 (first 16) |
| --- | --- | --- |
| IBMPlexSansArabic-Regular.woff2 | 400 | 74112e1b7bf2e2c5 |
| IBMPlexSansArabic-Medium.woff2 | 500 | c72f6986f50ded74 |
| IBMPlexSansArabic-SemiBold.woff2 | 600 | 869b2acd0a966060 |

The app embeds them (`src/fonts.rs`): DirectWrite unpacks the WOFF2 at run
time for the island, and the pages get them as `@font-face` rules.
