# Sprints

How sprints are named, planned and reported in this public repository.

This is the public version of the procedure. If this repository is ever made
private, follow "Changing this repository's visibility" in
`commit-messages-public.md`.

## Sprint names

Sprints here are named, not numbered. Each month has two, and a sprint's
name always carries its dates:

- **Early:** the 1st to the 15th of the month, for example
  "Early December 2026 (December 1 to 15)".
- **Late:** the 16th to the last day of the month, for example
  "Late December 2026 (December 16 to 31)".

Write the name and its dates together every time, in notes, plans and
commit notes, so a reader never has to work out which weeks are meant.

## Sprint notes

- Sprint notes are occasional. A sprint with nothing worth publishing gets
  no note.
- Notes live in the docs folder under `sprints/`, one file per sprint, named
  so they sort by date: `sprints/2026-12-early.md`, `sprints/2026-12-late.md`.
- `sprints/README.md` lists every published note, newest first, with its
  name and dates.

## What a note holds

A note covers three things.

1. **Planned:** the plan tasks chosen for the sprint, by their plan names
   (`Plan N, Task M: Task name`).
2. **Finished:** the plan tasks finished in this repository during the
   sprint, and the versions tagged.
3. **Next:** what is planned for the following sprint, by name and dates.

A note publishes only what is safe to make public. It leaves out time
available, blockers that involve other people, client matters, and the
retrospective. Those are kept privately.

## Template

```markdown
# Late December 2026 (December 16 to 31)

## Planned
- Plan 2b, Task 4: Restart recovery for the task queue
- Plan 2b, Task 5: Queue status over FFI

## Finished
- Plan 2b, Task 4: Restart recovery for the task queue

## Versions
- v0.0.3

## Next
Early January 2027 (January 1 to 15)
- Plan 2b, Task 5: Queue status over FFI
```

## How this fits with commits

Commit messages follow `commit-messages-public.md` in this folder. Commits name the
plan task they belong to, and a version is tagged when a plan task is
finished, so a sprint note's Finished and Versions lists can be checked
against the commit history.
