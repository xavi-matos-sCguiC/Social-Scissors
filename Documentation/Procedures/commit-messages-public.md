# Commit messages

How commits are written in this public repository, by maintainers and
contributors alike. The goal is a history anyone can read top to bottom and
know which part of the system changed, which feature it was for, and what
state the work is in.

This is the public version of the procedure. If this repository is ever made
private, follow "Changing this repository's visibility" below.

## The title

```
Part / Feature: What changed
```

- **Part** is the area of the architecture, as the project's plans name it
  (for example Core, FFI, Apple, Build, Docs, Config). Each repository lists
  its parts at the end of this file.
- **Feature** is the feature or plan task the work belongs to, using the
  plan's own name for it (for example Freshness, Decision log, Routing).
- **What changed** says what the commit does, in plain words.
- Write it so a person can read it: proper capitals where they belong,
  sentence case after the colon, no trailing full stop.
- Keep it to one line, about 72 characters where you can.
- When one commit spans two parts, join them with "and":
  `Core and FFI / Persistence: Refuse a missing snapshot over a non-empty log`.

Examples:

```
Core / Freshness: Classify each person as fresh, stale or unclear
FFI / Deck surface: Expose deck views, decide, guards and Undo to Swift
Docs / Plan 2a: Add the plan for core persistence and the Swift bridge
```

## The body

Leave one blank line after the title, then three blocks in this order.

```
Core / Freshness: Classify each person as fresh, stale or unclear

Plan 1, Task 3: Freshness signals

freshness() now works out a person's state from their latest interaction
and how many mutual contacts they have. Stored frequency answers expire
after their set period, and needs_answer() reports when one has.

Status:
✅ freshness() classifies a person from their latest interaction
✅ needs_answer() reports an expired stored answer
✅ Unit tests for contact-only and recent-interaction cases
```

A failed test goes in the same block, with its name and the reason if known:

```
💥 <test name> fails: <reason>
```

1. **Plan line:** which plan and task the commit belongs to, as
   `Plan N, Task M: Task name`. The numbered plans are in this repository's
   docs folder. If the work isn't in a plan yet, it gets added to the plan
   before it's committed; contributors can ask a maintainer to do this on
   the pull request.
2. **Notes:** detailed notes on what was done and why, in full sentences.
   Name files, functions and settings where it helps a reader find them.
   Say what was left out on purpose.
3. **Status:** one line per change, each opening with a state emoji.

## State emoji

Use these as a shorthand for the state of each piece of work.

| Emoji | State | Use it when |
|---|---|---|
| ✅ | Completed | The change is done and works |
| ⚙️ | In progress | The change is started but not finished in this commit |
| 🛡️ | Blocked | The work can't go on until something else happens; say what |
| 🪬 | Review needed | Someone needs to look at it before it counts as done |
| 🔮 | Reviewed | A review happened and is recorded (for example on a pull request) |
| 💥 | Failed | A test or step failed; say which and why if known |
| 🏁 | Feature complete | This commit finishes the plan task or feature |

Rules for the states:

- 🏁 goes on the last commit of a plan task, as its own line:
  `🏁 Plan 1, Task 3 complete`.
- 🔮 means a maintainer reviewed the change, whoever wrote it, and said so
  on the pull request or in the commit. 🪬 means it still waits for that
  review.
- Reviews from the community are welcome and read, but only a maintainer's
  review makes a change 🔮.
- 💥 and other test notes come only from tests that were really run, at the
  commit they describe. Never write a test result from memory or guesswork.
- 🛡️ names what it waits on, so the next person knows whom to ask.

## Versions and tags

- Versions follow semantic versioning: `<major>.<minor>.<bug>`.
- Every version change gets a git tag, for example `v0.0.2`.
- We stay at major 0 for now.
- Until tests cover all functionality, each new version is a bug-number
  increase only: 0.0.1, then 0.0.2, and so on.
- A new version comes when a plan task is finished: when a commit marked 🏁
  reaches main, tag it with the next version.
- A fix made between finished tasks gets no version of its own. It is
  included in the next finished task's version.
- If the repository keeps its version number in a file (such as
  Cargo.toml or package.json), update it in the 🏁 commit itself, so the tag
  and the file agree.

## Merging into main

- Nothing reaches main, by a merge or a direct push, until the change has
  tests written for it. A pull request includes the tests for its change.
- Before a merge, a maintainer runs the tests on their own machines.
- The results go in the Status block: ✅ for a pass and 💥 for a failure.

## Credit and authorship

- No `Co-Authored-By` lines or tool credits in commit messages.
- Credit for contributors, frameworks and tools, and the list of
  copyrights, copylefts and other intellectual property, goes in
  `CONTRIBUTIONS.md` at the top of the repository.
- Commits are authored under the contributor's own name and email.

## History

- A commit carries the date the work was really done. Commits are never
  backdated.
- Only a maintainer rewrites history on main, and only to reword messages
  to this style. Code, dates and authors stay as they were. If you have a
  clone from before a rewrite, fetch and reset your main to match.

## Before you commit

1. Run `git status` and `git diff` and check every change is meant to be in
   this commit.
2. Check the title names the part and the feature.
3. Check every status line has an emoji, and that test notes come from a
   real run.
4. Check this repository is still public on GitHub. If it has been made
   private, follow "Changing this repository's visibility" below.

## Changing this repository's visibility

This repository is public. If it is made private, work through this list in
order.

1. **Already published:** anything already public, including forks and
   clones made while it was public, stays out there. Making the repository
   private doesn't take it back.
2. **Switch:** change the visibility on GitHub.
3. **Swap the procedures:** replace `commit-messages-public.md` with
   `commit-messages.md` and `sprints-public.md` with `sprints.md`. Keep this
   repository's parts table. Update any other file that names them, such as
   `CLAUDE.md` or the README.
4. **Sprint notes:** published Early and Late notes can stay. From the next
   sprint on, notes follow the private procedure and use sprint numbers.
5. **Commit and check:** commit the swap as
   `Docs / Procedures: Switch to the private procedures`, and confirm GitHub
   shows the repository as private.

## Parts in this repository

| Part | Covers |
|---|---|
| Core | The Rust core domain crate, scissors-core |
| FFI | The Swift bridge crate, scissors-ffi |
| Apple | The Swift package and the Apple app |
| Build | Build scripts and packaging, such as the XCFramework |
| Docs | Plans, design and other documentation |
