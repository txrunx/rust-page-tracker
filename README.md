# Rust Page Tracker

Get told when a web page changes: prices, stock, job lists, rules or tenders. One small Rust program with a web dashboard, sign-in and alerts.

![A price change found by the tracker](/docs/changes.jpg)

## What it does

- Reads web pages on a schedule and saves a version whenever the text changes.
- Shows what was added and removed, line by line.
- Can watch only one part of a page and ignore noisy lines, like dates and counters.
- Sends an alert on every change, or only when certain words appear: Slack, Discord or any JSON webhook.

It is inspired by changedetection.io and written from scratch.

## Know the limits

- It reads the page as the server sends it. Pages that JavaScript builds in the browser, or that need a sign-in, can't be tracked yet.
- It refuses addresses inside your own network unless you set `allow_private_addresses = true` in `client.toml`.
- Check a website's terms before tracking it for a client.

## Run it on Windows

You need [Rust](https://rustup.rs) and nothing else. The first build downloads the right toolchain and takes a few minutes.

```powershell
cargo run --release
```

Open <http://127.0.0.1:8080> and create the admin account.

## Run it on Linux

The Linux build has not been tested yet. It needs a C compiler, `pkg-config` and the OpenSSL headers.

```sh
RUSTUP_TOOLCHAIN=stable cargo run --release
```

## Set it up for a client

1. Copy this repository.
2. Edit `client.toml`: name, colours, time zone, and which apps are on.
3. Replace `branding/logo.svg`.
4. Start it and create the admin account **before** the site is reachable from the internet. Until then, the first visitor could create it.
5. Put it behind a web server that provides HTTPS, pass on the original `Host` header, and set `secure_cookies = true`.

Back up the `data` folder while the program is stopped. It holds everything.

## Test it

```powershell
cargo test
```

The tests start the real server on a free port and use it like a browser would.

## More apps

This project is made from [rust-client-starter](https://github.com/txrunx/rust-client-starter), which has all apps together in one dashboard.
