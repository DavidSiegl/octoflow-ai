Level: patch

- An error of git, or of the lookup of `origin`'s repository by `gh`, shows only the words that say what is wrong, such
  as `could not read Password`, and names the command to run by hand to see the rest, where a URL of `origin`'s or in a
  `url.<base>` setting has a password or an HTTP user name, where git's settings cannot be read, and for a fetch or push
  in a project with submodules. docs/usage.md, "When `origin`'s URLs change", has the details.
