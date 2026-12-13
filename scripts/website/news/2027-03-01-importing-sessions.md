---
title: Bringing your sessions over from MobaXterm, PuTTY and SecureCRT
slug: importing-sessions
publish: 2027-03-01
summary: The session importers for MobaXterm, PuTTY and SecureCRT: what they read, what they never read, and what isn't covered yet.
---

Nobody switches terminals if it means typing in two hundred hosts again. MyXterm has had importers since its first days. This post explains what they read and, just as important, what they don't.

## MobaXterm

Import MobaXterm Sessions… in the menus, or Import on the Hosts page, reads a `.mxtsessions` export or a `MobaXterm.ini` file. The parser landed on 27 November ([6001002](https://github.com/adramelech/MyXterm/commit/6001002)) and the import action the same day ([a18d5de](https://github.com/adramelech/MyXterm/commit/a18d5de)).

- It brings over SSH sessions with their folders and SSH gateways. It understands MobaXterm's escaping and old Windows code-page text.
- It **never reads passwords**, even when the file contains them.
- Other session types are skipped and counted, and a banner tells you how many sessions came in and what was left out.
- Importing again is safe. Sessions get stable ids, so a second import doesn't create duplicates.

## PuTTY and SecureCRT

Both importers landed on 27 November ([413e398](https://github.com/adramelech/MyXterm/commit/413e398)) and got menu items the same evening (Import PuTTY Sessions… and Import SecureCRT Sessions…, plus a source picker on the Hosts page, [c850b28](https://github.com/adramelech/MyXterm/commit/c850b28)).

- **PuTTY:** `.reg` exports (UTF-16 or UTF-8, including old REGEDIT4 files) and the `~/.putty/sessions` folder on Linux. It reads host, port, user, key file, compression, X11, agent forwarding, keepalive and remote command. PuTTY's Folder/Name convention becomes folders. Proxy settings and `.ppk` or Windows key paths are reported, so you know what to fix by hand.
- **SecureCRT:** XML exports and the `Config/Sessions/*.ini` tree. Saved passwords are counted and reported, but never decoded or stored. The XML reader rejects DOCTYPE declarations and doesn't expand entities, so a hostile export can't use the classic XML tricks.

Every parser has limits on file size, line length, field length and session count. The tests include truncated and garbage input, and the PuTTY and SecureCRT parsers alone came with 23 new tests.

## Credentials stay with you

No importer moves secrets. After an import, you add the passwords you need as named credentials, which live only in your OS keychain. A previous post covers how those work.

## Not done yet

As of 28 November 2026:

- The PuTTY and SecureCRT importers have not been checked against exports from the real programs yet.
- Reading PuTTY sessions straight from the Windows registry, and a dry-run preview before importing, are not there.
- Non-SSH sessions (RDP, VNC, Telnet, serial) are not imported from any of these tools.
- **Royal TS is planned, not started.** A written comparison looked at what an import would take. The plan is to bring over connections and the names of credentials, never the passwords ([ROYAL_TSX_GAP_2026-11-28.md](https://github.com/adramelech/MyXterm/blob/main/docs/research/ROYAL_TSX_GAP_2026-11-28.md)).

Status: SESS-005, SESS-006 and SESS-008 in [features.toml](https://github.com/adramelech/MyXterm/blob/main/docs/features.toml).
