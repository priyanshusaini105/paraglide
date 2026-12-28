# Security

Paraglide controls your mouse and keyboard and sends screenshots to a model provider. Please treat
bugs that could make it act without you meaning it to as security issues.

## Reporting

Use GitHub's private vulnerability reporting: the **Security** tab of this repository, then
**Report a vulnerability**. Please don't open a public issue for these.

Especially interested in:

- a way for on-screen content (a web page, an email, a document) to make Paraglide do something
  you did not ask for (prompt injection through the screenshot);
- a risky action (sending, deleting, paying, running a terminal command) that runs without asking;
- the kill switch (mouse into a screen corner) failing to stop it;
- keys, recordings or screenshots leaving your machine other than to the model provider you set.

## How it protects you today

- **Risky steps ask first**: a keyword list (send, delete, pay, sudo, ...), the model's own `RISKY`
  flag, and any Enter or Send while the request is about messaging someone. A "no" holds for the rest
  of the task. Saved routines ask again every time.
- **Other programs can't approve**: `paraglide mcp` talks to the app over a port on this computer only,
  with a random token in a file only you can read (`control.json`). It can start and stop tasks, but only
  you can allow a risky step, and countdowns and "don't ask again" don't apply to its requests. Any
  program running as you can read that file, so it is no barrier against malware on your account.
- **Android over MCP**: off at first. It listens on the phone itself (127.0.0.1) only, wants a random token with every
  call and refuses web pages. Like on the desktop, it can start and stop tasks, never approve a step. Tokens of servers
  you connect are kept encrypted and only go to that https address.
- **Android and payments**: Paraglide gives up Accessibility when a payment or bank app it recognises opens.
- **Kill switch**: moving the mouse into any screen corner stops the current request.
- **Limits**: at most 40 model turns, 12 commands per turn and 10 minutes per request; going in circles
  stops it.
- **Dry-run by default**: nothing is clicked unless you pass `--live`.
- **Local data stays local**: logs, audio and screenshots are written under
  `~/.local/state/paraglide/` and never uploaded by Paraglide. Screenshots and your request are
  sent to the model provider you configure. Speech-to-text runs on your machine.
- API keys come from Settings (kept in the system keyring; on Windows, your user environment), the
  environment, or a `.env` file that git ignores. The window is only told whether there is a key, never the key.

This is a proof of concept: the screen is untrusted input to the model, and these checks reduce
the risk but do not remove it. Don't leave it running live, unattended, on a machine with access
to things you can't afford to lose.
