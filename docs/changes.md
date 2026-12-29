# Changes and undo

Each request ends with the list of files it changed.

- **View** compares them in the editor. Your real file is on the right; the arrow
  between both sides restores only that block.
- **Undo** reverts one file or the whole request, and can be redone. A file that changed
  afterwards is left alone, and Kravn tells you.
- When a model asks permission to edit, **View in the editor** shows the change before it
  happens, with ✓ and ✕ to decide right there.

## Separate copy

In `+`, **Work in a separate copy** uses another folder and another git branch
(`kravn/<id>`). Your files don't change until you bring the changes to the project. If
something conflicts, nothing is applied.

The project needs at least one commit. The copy starts from that commit, without what you
haven't committed yet.

## How it works inside

`snapshots.rs` saves the state of the project before and after each request in a git
store of its own, outside the project. It never uses git commands that discard changes.
In a very large project, a request that takes too long to save can't be undone.
