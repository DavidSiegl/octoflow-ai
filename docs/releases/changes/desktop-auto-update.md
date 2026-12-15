Level: minor

- The desktop app's AppImage and macOS app update themselves. When a newer release is out, an update banner offers it,
  checked at start and then at most once a day; **Update and restart** asks about unsaved work and running runs as
  closing the window does, then downloads the release, checks its signature, installs it and restarts. Dismiss hides
  the banner until the next newer release. A dev build never checks, and a failed check shows nothing.
- A `.deb` install shows the same banner, but its **Download** opens the release's page on GitHub rather than
  installing anything: the `.deb` is apt's to update, by hand.
- Each release publishes the app's update: `latest.json`, which the update banner checks, beside the AppImage and the
  macOS app as `octoflow-desktop-macos-arm64.app.tar.gz`, each with its `.sig`. A signature names the release's
  version, and the app installs a download only when it names the version `latest.json` announces, so a rewritten
  `latest.json` cannot move an app back to an older release.
