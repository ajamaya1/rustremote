# Change control

How a change gets into LabCommander, and where to look up what changed, when and why.

## The rules

1. **One change, one branch.** Every feature or fix is written on its own branch, never directly on `next` or `main`.
2. **Tested before it is combined.** A branch is merged into `next` only after the code checker (clippy, warnings are errors) and the tests pass. Merges are never fast-forwarded, so each one stays visible in the history as "Merge <branch>".
3. **Recorded.** Every merge into `next` gets a line in [change-records.md](change-records.md): what, when, which commit, how it was tested, what was not tested, and how to undo it. User-visible changes also go into [CHANGELOG.md](../CHANGELOG.md) and the user guide in `wiki/`.
4. **Checked for private details.** Before anything is pushed to GitHub, the new lines are searched for computer names, addresses, account IDs, keys and passwords. The repository is public and holds none of these.
5. **Pushed.** `next` is pushed to GitHub after each tested batch, so the work can be picked up on any computer.
6. **Released on purpose.** `main` only moves for a release, in this order:
   - on `next`: all tests pass on Windows and on the Mac in release form, and the dependency check finds no known vulnerabilities,
   - the hand tests that only a person can do are ticked off, or listed as open in the release notes,
   - the owner approves the release pull request (`next` into `main`), which lists every change record since the last release,
   - `main` moves, and the release script builds and tests both versions again from exactly that commit before anything is posted (see [RELEASING.md](RELEASING.md)),
   - the list of checksums is signed with the release key, and the release is tagged `vX.Y.Z`. The updater only installs a file whose checksum is in that signed list.
7. **Built locally.** Builds, tests and releases run on the owner's own computers. There is no build service, on purpose.

## Undoing a change

Every merge can be taken back on its own with `git revert -m 1 <merge commit>` (the commit is in the record). A release is taken back by releasing the previous version's code under a new, higher version number: the updater never installs a lower version.

## Who does what

- **Owner:** decides what is built, does the hand tests, approves releases.
- **Lead:** combines branches, runs the full tests, keeps the records, pushes.
- **Workers:** one branch each; they never push or merge.
