Level: minor

## Runs answer review threads and take their task from a GitHub issue

`--answer-reviews` (`run`, `drain` and `resume`), or `answer_reviews = true` in the workflow, has a run that watches its
pull request also answer its unresolved review threads where someone with write access commented since the run last
replied. In each review round the Builder fixes, declines or asks in each thread, seeing only writers' comments; the
run pushes what changed, then replies in each thread, and never resolves one. A round that asks in a thread notifies
you, and `list`, `show` and the app say "waiting on your answer in N review threads" until you answer or resolve them.
Review rounds count toward `--max-watch-fixes`; `--no-answer-reviews` turns them off.

`--review-bot LOGIN` (repeatable; `review_bots` in the workflow) has such a run also answer threads a named bot opened,
such as `copilot-pull-request-reviewer` or `coderabbitai`. Only the comment that opens the thread counts, never the
bot's replies. Name only bots that people without write access cannot make comment. One gap is known: a bot's reply
may pass for the thread's opener once the comment it answered is deleted (`TODO.md`).

`run --issue N` takes the run's task from GitHub issue N: its title and body when its author has write access, then
the comments of people with write access, oldest first; bots' text is left out. A closed issue, or one that no writer
wrote in, is refused. `show` names the issue, and the pull request's body says `Closes #N`.
