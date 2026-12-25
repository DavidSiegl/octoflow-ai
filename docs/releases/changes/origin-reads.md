Level: patch

- An error of git, ssh or gh about `origin` shows its URLs as the engine's other messages do: without passwords and HTTP
  user names, and with words in place of a URL in which it is not clear which part is the login. The rest of the error
  is as before, and so is an ssh user name without a password, as in `git@github.com`.
