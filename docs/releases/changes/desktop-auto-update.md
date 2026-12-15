Level: minor

- The desktop app's AppImage and macOS app update themselves. When a newer release is out, a banner offers it, checked
  at start and then at most once a day; **Update and restart** asks about unsaved work and running runs as closing the
  window does, then downloads the release, checks its signature, installs it and restarts. Dismiss hides the banner
  until the next newer release. A dev build never checks, and a failed check shows nothing.
