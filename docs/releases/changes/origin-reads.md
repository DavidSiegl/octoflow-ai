Level: patch

- Where a URL of `origin`'s, or one in a `url.<base>` setting of git's, has a password or an HTTP user name, an error of
  git or gh shows the words that say what is wrong, such as `could not read Password`, and says that the rest is left out
  and to run the command by hand to see it. Other errors are as before, also with an ssh user name alone, as in
  `git@github.com`.
