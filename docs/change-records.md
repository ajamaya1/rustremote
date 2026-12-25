# Change records

One line per change combined into `next`, newest first. Rules: [CHANGE-CONTROL.md](CHANGE-CONTROL.md).
"Tested" lists what was run for that merge. "Open" lists what still needs a person.

## Not released yet (after 0.6.9)

| # | When | Commit | Change | Tested | Open | Undo |
|---|------|--------|--------|--------|------|------|
| 19 | 2026-12-24 20:40 | 0a36b03 | Merge `mac-native`, second part: Windows asks before quitting ends open sessions (as the Mac does) and reopens its window where it was, on a visible screen. "No lock" on a Mac says why when the keychain refuses, and leaves the lock as it was. macOS no longer adds a second full-screen menu item that took keys from sessions. | Windows: checker, 188 app tests, library tests (two timing tests failed once with the PC fully loaded, passed 3 of 3 alone). Mac: by the branch. Real-window runs with throwaway data on both. | A real shutdown or update on Windows; two screens; "No lock" succeeding on a Mac. Windows Defender flagged one unsigned test build (a guess by its machine learning): check the signed release build before release. | `git revert -m 1 0a36b03` |
| 18 | 2026-12-24 20:22 | a14c237 | Housekeeping from the docs review: a withdrawn font package replaced by its fixed version (owned_ttf_parser 0.25.3, with ab_glyph 0.2.33), generated Mac release lists no longer kept in the code, two wrong comments corrected, the release order in the rules matched to what the script does. | Checker and app tests on Windows; dependency check. | - | `git revert` that commit |
| 17 | 2026-12-24 20:20 | 6eca114 | Developer documents: README, how the code is laid out, how to build on each system, how a release is made, a change log for users, security and third-party notes brought up to date. | Read against the code and scripts by the writer; nothing built. iPad parts untried. | No LICENSE file yet: the owner decides. | `git revert -m 1` that merge |
| 16 | 2026-12-24 20:15 | 5677986 | User guide brought up to date with everything combined so far; eight new pages. Pages for features not combined yet carry a "pending" mark at the top and must not be released before their feature. | All 66 links checked by script. Wording checked against the code by the writer; nothing was built. | Read-through by the owner. Pending pages: Home (name), iPad, Your-devices, Password-managers. | `git revert -m 1` that merge |
| 15 | 2026-12-24 20:10 | 6d3ae34 | Safety: the app ignores `SSLKEYLOGFILE`, a debugging switch that would make the Mac's Remote Desktop code write connection keys to a file. | Checker on Windows; read against the TLS library's code (the switch is read when a connection is set up). | - | `git revert 6d3ae34` |
| 14 | 2026-12-24 19:53 | d673b03 | Windows 365 on Mac: the name of a session's sign-in storage is built in a way that also passes the strict checks of test builds. Same names as before. | Mac: all tests, test and release form. Windows: checker clean. | Sign-in to Windows 365 on a Mac, by hand. | `git revert d673b03` |
| 13 | 2026-12-24 19:43 | f7d9740 | Merge `calm-ui` (includes `mac-native`): the calmer look on every screen; Mac menu bar, closing hides the window, question before quitting, company rules on the Mac; menu commands follow the focused window. | Windows: all tests. Mac: all tests after record 14. Real-window run and 208 pictures on both. Dependency check clean. | Real clicks in the Mac menu with a session window in front. "No lock" on a normally started Mac app. | `git revert -m 1 f7d9740` |
| 12 | 2026-12-24 19:36 | 6a9f002 | Merge `own-windows`: a session can live in its own window and go back to a tab. Fix: a busy or minimised session window no longer stops the others redrawing. | Windows: library and app tests. Mac: app tests (by the branch). Real-window run on both. | Real typing, clipboard and SSH in own windows. Taskbar preview of a locked vault. | `git revert -m 1 6a9f002` |
| 11 | 2026-12-24 19:28 | 481e3b0 | Live video: when the decoder hangs, the session ends with that reason, not with a misleading "couldn't be repaired". | The test for it 16 times in a row on Windows (failed 1 in 4 before). | - | `git revert 481e3b0` |
| 10 | 2026-12-24 19:27 | 58237f1 | Merge `win-speed`: classic VNC pictures are unpacked faster; a minimised window on Windows uses almost no processor time. | Windows: checker, library and app tests. | Speed with a real Mac, by hand. | `git revert -m 1 58237f1` |
| 9 | 2026-12-24 19:11 | 81c3c56 | Merge `mac-video` and `win-video`: live video to Macs on the Mac (Apple's decoder) and on Windows without an Nvidia card (Windows' own decoder). | Windows: checker, app tests. | Live video with a real Mac. Intel and AMD graphics. Microsoft's HEVC add-on. | `git revert -m 1 81c3c56` |
| 8 | 2026-12-24 19:01 | 13797fe | Merge `win-rdp`: smoother Remote Desktop tabs on Windows, "Send keys". | Windows: checker, app tests. | "Send keys" to a real PC (it failed in background tests). | `git revert -m 1 13797fe` |
| 7 | 2026-12-24 19:01 | 761ef6c | SSH: a server can no longer fill the memory with an endless window title. | Its own tests and the terminal tests on Windows. | - | `git revert 761ef6c` |
| 6 | 2026-12-24 18:47 | 34f169c | Merge `safety-gaps`, second part: more of the safety fixes from the review. | Windows: checker, app tests (with record 5). | - | `git revert -m 1 34f169c` |
| 5 | 2026-12-24 18:47 | f5039de | Merge `mac-365`: Windows 365 tabs on the Mac, with the same rules as on Windows. Deleting a session removes its password first, then its kept sign-in. | Windows: checker, app tests. Mac: by the branch. | Windows 365 sign-in on a Mac. | `git revert -m 1 f5039de` |
| 4 | 2026-12-24 18:42 | 488bc71 | Merge `mac-rdp`: the Mac's Remote Desktop engine: sharper picture (H.264), full screen, resizing. | Checker on Windows. Mac: by the branch. | RDP from a Mac to a real PC. | `git revert -m 1 488bc71` |
| 3 | 2026-12-24 18:36 | 0828de7 | Merge `ipad-touch`: touch, pointer and keyboard handling for the iPad's session view. | Checker on Windows. Simulator tests by the branch. | A real iPad. | `git revert -m 1 0828de7` |
| 2 | 2026-12-24 18:35 | 0a7df88 | Merge `ipad-tailscale`: reading the list of Tailscale computers for the iPad. | Checker on Windows. Tests with made-up answers by the branch. | A real Tailscale account. | `git revert -m 1 0a7df88` |
| 1 | 2026-12-24 18:35 | 21d4158 | Merge `safety-gaps`: safety fixes from the review. | Checker on Windows. | - | `git revert -m 1 21d4158` |

Tested together at record 14: every test on Windows (test form) and on the Mac (test and release form), dependency check with no known vulnerabilities.

## Released

| Version | When | Commit | Notes |
|---------|------|--------|-------|
| 0.6.9 | built 2026-12-24, not posted yet | 7df259f | Both versions built and tested locally. Waiting for one hand test (log in to a Mac) before it is posted. |
| 0.6.8 | see the GitHub release | tag `v0.6.8` | Windows only. |
