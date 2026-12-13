# Use freemux From Your Phone, Away From Home

`freemux` is a terminal UI, so you do not have to be sitting at your computer to use it. Leave the PC on at home, connect to it from your phone — from mobile data, another Wi-Fi network, or anywhere else — and drive the same `fmx` you use locally. This needs no `freemux` server, no open modem port, and no new code; you are reusing connection tools that already exist.

## 1. Lightweight and recommended: Tailscale + SSH (Termius)

Tailscale puts your PC and phone on one private, encrypted network wherever they are. The PC gets a private `100.x.x.x` address, so there is no router port forwarding and no need for a public IP or for both devices to share a network. If a direct path is impossible, Tailscale relays the traffic for you.

1. Install **Tailscale** on the PC and on the phone, and sign in with the same account on both.
2. Enable the SSH server on the PC and set it to start automatically — the built-in OpenSSH Server optional feature on Windows, the SSH server on macOS/Linux.
3. Install **Termius** (or any SSH app) on the phone and add a host: the PC's Tailscale IP, port `22`, and your PC username with a password or SSH key.
4. Connect, `cd` into your project, and run `fmx`. Rotate the phone to landscape.

Phone SSH apps provide an extra key row for `Ctrl`, `Esc`, `Tab`, arrow and `F` keys, which the TUI needs; the bottom of each screen shows the keys for that screen. For a quick one-off job you can skip the TUI forms entirely:

```bash
freemux run --backend opencode "run the tests and summarize the failures"
```

> **Connect as the account that has your agents.** Normally that is your main PC user — the one under which `freemux`, OpenCode, Kilo, Codex and the other backends are installed, logged in, and on `PATH`. A brand-new SSH-only user starts with an empty profile: `fmx` may not even be found, and every backend shows as missing. If you really want a dedicated remote user, install `freemux` and every CLI under that profile too, with their own logins.
>
> Before you leave, check in the Tailscale admin console that the PC's key will not expire while you are away, and test once with Wi-Fi off, on mobile data.

## 2. Visual and simplest: AnyDesk or RustDesk

If SSH and Tailscale feel unfamiliar, remote desktop does the same job with a picture: install **AnyDesk** or **RustDesk** on the PC and on the phone, connect by the PC's ID, and you see the actual desktop. Open a terminal there and run `fmx` exactly as you would at home — no SSH concepts needed, and you can also drive your IDE or other GUI apps the same way.

The trade-off is weight: the whole desktop is streamed to a small phone screen, so pinching and zooming come with it. For terminal-only work SSH is lighter and easier to type in; remote desktop is better when you need the GUI too.

There is also an indirect route worth knowing: if your Manager IDE (Antigravity, Claude, …) offers remote control, the agent running on your PC can call `freemux` itself — through its MCP tools (`run_agent`, …) or by running `freemux run` in its terminal. You type the instruction in the IDE app, and `freemux` still executes on the PC with your installed backends. The TUI screen itself does not stream there; you drive it by asking the agent.

## Security and limits

Anyone who can open this terminal can run commands as that user and use your installed agents and their subscriptions — treat the connection like handing over your keyboard.

- **Never port-forward SSH (port 22) to the internet.** Reach the PC only through the Tailscale private network, or through a trusted remote-desktop account.
- Prefer an SSH key over a password; if you use a password, make it long and unique. Turn on two-factor authentication for your Tailscale and remote-desktop accounts.
- Leave runs `read-only` and raise the permission to `safe-edit` or `yolo` only when the task needs it.
- The PC must stay powered on and awake: disable sleep, and let Tailscale and SSH start with Windows. None of these tools can wake a sleeping or switched-off PC, or survive a power cut.
- A dropped connection ends the SSH session and the TUI/run inside it — there is no detached session waiting on the PC side. Keep the phone app in the foreground during a run, and start long jobs from the desk when you can.
- **macOS/Linux hosts: use `tmux` or `screen`** to keep long chains and parallel runs alive through a dropped connection. Start `tmux new -s fmx`, run `fmx` (the TUI) or a one-shot `freemux run` / `chain` / `parallel` command inside it, and after reconnecting run `tmux attach -t fmx` (with `screen`: `screen -S fmx`, then `screen -r fmx`). Neither ships with native Windows, and neither survives the host sleeping or rebooting.
