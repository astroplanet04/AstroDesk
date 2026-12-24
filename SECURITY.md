# Security policy

Only the latest release receives fixes.

Please do not open a public issue for a vulnerability. Use
[private vulnerability reporting](https://github.com/astroplanet04/AstroDesk/security/advisories/new) and include the
version, the steps to reproduce it and its impact.

The most useful areas to look at are the handshake (`crates/protocol`), the relay (`crates/relay`) and file handling
(`crates/app/src/transfer.rs`).
