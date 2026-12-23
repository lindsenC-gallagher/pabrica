# pabrica browser extension

Adds pabrica's buttons to GitHub and TFS pages. It does no work itself: every button calls the pabrica app on this PC, which does the work with its own features.

## What it adds

- **GitHub PR pages:** a panel with Ask Claude, Summarise, Review, Summary page and the review findings.
- **GitHub PR lists:** each PR on pabrica's board is coloured by what it needs from you.
- **TFS pages:** the checks on your own work items, each with a Fix button. pabrica asks you in its window before it writes.
- **Toolbar button:** what pabrica works on now, what waits on you, and what finished lately.

pabrica's own **PRs** page does not use this extension. It has its own script (see `docs/specs/board.md`).

## Set it up

1. In pabrica's `config.yaml`, turn the endpoint on:
   ```yaml
   extension:
     enabled: true
     port: 47831
     origins: ["chrome-extension://<the id the options page shows>"]
   ```
2. In Edge or Chrome, open `edge://extensions`, turn on Developer mode, choose **Load unpacked** and pick this folder.
3. Open the extension's options. Copy the origin it shows into `extension.origins`, then restart pabrica.
4. Paste the secret from `<pabrica data folder>/extension/secret.txt` into the options page and click **Test**.
5. For TFS, type your TFS address in the options page and allow it.

## Security

- pabrica listens on `127.0.0.1` only, and checks `Host`, the exact `Origin` and the per-install secret on every call. CORS names your extension's origin, never `*`.
- pabrica also looks up the program behind each call. Only the installed Edge and Chrome may call, and a refusal names the program and path it saw. An agent, or anything an agent started, is refused even with the right secret. If an agent opened your browser, close all its windows and open it yourself.
- The extension is a plain API client with no session. It may call only the methods in `api.js`. pabrica refuses window-only, `app.*` and `secret.*` methods whatever the extension sends.
- It never acts on someone else's code: pabrica refuses a write to a PR whose row is untrusted.
