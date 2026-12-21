### Protection

- Protection that was running comes back after the computer restarts. On Linux with systemd, Orbit adds a small start of its own that runs at login, or at boot when the account is set to run without a login (`loginctl enable-linger`; Orbit never changes that setting itself). Everywhere, also on a Mac, opening Orbit starts it again.
- It starts only on the settings it last ran with, on the computer it last ran on. A copied or restored Orbit folder starts nothing by itself: call `prepare_watchdog` there.
- When protection starts for the first time, and in the watchdog settings, Orbit says what a restart does (`after_restart`: `starts`, `note`, and the `command` that changes it). `restart_on_host_reboot` is now the real value; it used to be always `false`.
- No login start is added when a service already manages the watchdog, or when the guardian key's passphrase or cloud login comes from the app that runs Orbit. A login start you remove or switch off stays off.
- `orbit-watchdog --remove-login-start --config <watchdog.toml>` removes it; `--restore-login-start` puts it back. Without it, protection still starts when Orbit opens.
- Protection that runs but hasn't completed a check of a wallet for more than 10 minutes now asks for a restart, and names the wallet and network. Before, it read "catching up" for as long as it lasted. `protection.status` is `watchdog_stuck`; ask the user before calling `restart_watchdog`. It never asks while a pause is being sent.
- Protection you stopped yourself also comes back when Orbit opens. To run it on another computer with the same guardian key, don't open Orbit with this folder here.
