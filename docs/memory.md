# Memory

The memory belongs to the project, not to a model. It lives in `.kravn/memory/`, and the
notes travel with git.

- `MEMORY.md` and the notes use Claude Code's format. Claude reads and writes them
  through its official option; the other models get the index and the instructions to
  add notes.
- `journal/` records, one file per day, what was asked, which files changed and with
  which model. It is **out of git**, because it keeps your requests as you wrote them.
  To share it, delete those lines from `.kravn/.gitignore`.

Notes Claude Code already had about the project are imported without touching the
original. Notes about you are not copied: only Claude gets them.

## Why it works this way

- Keeping it outside the project, or hidden from git, was ruled out: the point is that
  anyone, with any model, starts with the same knowledge.
- Folder names are in English, like the rest of the project's structure.
