# Separately for Linux x86-64

This package contains Separately's CLI and MIT license. It does not contain
Cursor, VS Code, other vendor apps, desktop shell completions, or the test
canary. Install the vendor app separately before launching it.

For the tarball, unpack it into a directory you own. Run `./separately --version`
or put `separately` on your PATH. On Debian or Ubuntu, once you have verified
the package's published SHA-256, install the local .deb with your package
manager. The DEB declares the minimum glibc version required by the built
executable. Inspect it with `dpkg-deb -f separately-vVERSION-x86_64-unknown-linux-gnu.deb Depends`.
The tarball carries the same executable and has the same runtime requirements.

Try the launcher without starting any application:

```sh
separately list
separately add cursor work
separately run cursor work --dry-run
separately remove cursor work --purge
```

`add` generates the per-profile desktop entry. If you move the extracted
Separately binary, close the app and run `separately wrapper-refresh cursor
work` from the new binary with the intended store. Do not remove the profile
to repair its shortcut. Optional sandbox mode requires
bubblewrap and uses xdg-dbus-proxy for session-bus forwarding. `separately doctor`
can diagnose missing tools. Launch and taskbar behavior depend on the recipe,
installed app, and desktop session; package verification does not certify them.

Full instructions: https://github.com/smresponsibilities/separately
