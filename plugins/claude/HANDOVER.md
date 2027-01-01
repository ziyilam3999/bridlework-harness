# Handover, from one AI session to the next

For an AI: the old session notes what is open, the new one reads it and goes on. Each command works in a new shell. The notes
are in `~/bridlework-notes`. No `~/bridlework/plugins/claude/handover.py`: this version has no handover, tell your user.

## The old session
Note each of these when it happens, in one line of your own words. The first `note` makes the folder and its git repo. Jobs of
`job.py` are listed until they pass. Note the ask, and a pass as a fact.
- ask: a thing your user asked for. It stays listed; when it is done, note a fact that says so.
- question: asked of your user, not answered yet. answer: what your user said, no guess; it closes the question.
- fact: something you learned that the next session needs.

```sh
python3 ~/bridlework/plugins/claude/handover.py note ask 'Make the greeting say hello'
python3 ~/bridlework/plugins/claude/handover.py note question 'Should the farewell change too?'
python3 ~/bridlework/plugins/claude/handover.py note fact 'The greeting is in src/greeting.txt'
python3 ~/bridlework/plugins/claude/handover.py note fact 'The user wants small commits'
```

Each prints its number, such as `q1`. Keep the text in single quotes, with no apostrophe. A home path, a mail address and the
like are refused: write `~` for the home folder. No secrets: the scan does not know each one. To close an open question:

```sh
python3 ~/bridlework/plugins/claude/handover.py note answer q1 'No, only the greeting'
```

Before you hand over, look back once from the start of your session for asks, questions and facts you did not note, and note
them. Then write each fact on a page: `~/bridlework-notes/notes.md`, or another `.md` file in that folder, not `log.md`.
Write it in plain words with its number in square brackets, such as `[f1]`. In the block below put your user's own facts and
numbers, not these two. A fact counts when its number is on a page of the last commit. Commit pages and `log.md`, not `handover.json`.
No `~/bridlework-notes/.git`, and `log.md` empty or not there: nothing was noted yet, skip the next block.

```sh
printf '%s\n' '- The greeting is in src/greeting.txt [f1]' '- The user wants small commits [f2]' >> ~/bridlework-notes/notes.md
git -C ~/bridlework-notes --git-dir .git add -- '*.md'
git -C ~/bridlework-notes --git-dir .git commit -m 'notes for the handover'
```

If git does not know your name or email, ask your user; do not make them up. If your rules refuse a command, give it to your
user to run. Then write the handover:

```sh
python3 ~/bridlework/plugins/claude/handover.py write
```

After `Handover written` tell your user to say in a new session: "Read ~/bridlework/plugins/claude/HANDOVER.md and take over."
After `Stopped:` no new handover was written:

- `facts on no page`: put each on a page and commit, or say why it stays off, commit as above again, then write again:
  `python3 ~/bridlework/plugins/claude/handover.py note open f2 'the reason'`
- something cannot be read: mend what the message names, then write again.

Only in an emergency, such as a session about to end: `write --late` writes in spite of both and marks the handover late. If it
stops too, commit the pages and `log.md` and tell your user the same sentence: `read` also works with no handover.

## The new session
The old session has to be finished: if in doubt, ask your user. Run `read`: it gives each fact, those on a page last and with
the page's name, and cuts no row (send long output to a file). Then open the pages: the `.md` files in `~/bridlework-notes` but `log.md`.

```sh
python3 ~/bridlework/plugins/claude/handover.py read
```

- `COULD NOT BE READ`: lists may be wrong. Mend it, then read again, or tell your user. An empty `log.md` drops the notes: ask your user first.
- `DIFFERS`: something changed after `write`; the line gives both sides. `objective` means the asks, `active_tickets` the jobs,
  `blockers` the questions, `wiki_pages` the facts. In your first `read`, find out what: a late note, a passed job, a part
  not read, a new job, a loss. Later your notes and commits can show so too: no fault; the next `write` ends it.
- `written late`: the handover was made with `write --late`, so facts may be on no page or a part unread.
- `There is no handover.json`: none written, or it is gone. The lists come from `log.md`, the pages and the jobs: go on.

Tell your user the asks not done, the open jobs and questions, and the facts. Then, noting and committing as the old session did:
1. Facts not seen on a page: one `left open` stays off. Put the others on a page with their number and commit, as above.
2. Open questions: ask your user, and note the answer with `note answer`.
3. Open jobs, made with `job.py` (one that passed is not listed): tell your user the line they type to go on, with its name:
   `python3 ~/bridlework/plugins/claude/job.py open fix-greeting`

## Limits
- A job closed for failed runs, or one nobody wants any more, still stands as open, and `read` does not say so: ask your user.
- The engine verb `session packet-resume` does not take this packet.
