Level: patch

- An error of git, or of the lookup of `origin`'s repository by `gh`, shows only the words that say what is wrong, such
  as `could not read Password`, and names the command to run by hand to see the rest, where a URL of `origin`'s or in a
  `url.<base>` setting has a password or an HTTP user name, where git's settings cannot be read, and for a fetch, or
  a push that may go on to submodules, in a project that has or once had one. docs/usage.md, "When `origin`'s URLs
  change", has the details.
- The secret scan before a push reads the commits that no branch or tag of `origin`'s has, as `origin` says right before
  the scan, and no longer goes by the clone's last fetch. A commit that only a since deleted or rewritten branch of
  `origin`'s had is scanned again, so a secret in it now stops the push. Where the clone lacks a branch it needs for
  that, the run fetches its commits without changing a ref. While `origin` cannot be asked, nothing is pushed; a short
  outage is waited out. Where only branches that the clone does not follow cannot be fetched, the run says so, scans
  more, and goes on.
- A push stopped for a secret in a commit that the run started on top of now says what gets it going again. It used to
  advise `git reset --soft`, which keeps such a commit. In a fix round, where it means that the pull request's branch
  was rewritten or deleted meanwhile, it says that a resume drops the round, and how to keep its commit.
