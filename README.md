<div align="center">
  <img src="data/icons/hicolor/scalable/apps/io.github.nnoidea.Netwerk.svg" width="160" height="160" alt="Netwerk icon" />
</div>

# Netwerk

A fast, lightweight NetworkManager GUI built in Rust with **GTK 4 and Libadwaita** for people that like to build their own modular system.

## Features

- **Wi-Fi**: Toggle Wi-Fi, scan and connect to networks, and view signal details.
- **Ethernet**: View wired interfaces and connect or disconnect profiles.
- **Saved Networks**: Toggle auto-connect, set priority, and forget saved networks.
- **Per-Network DNS**: Use presets (Cloudflare, Quad9, Google) or custom DNS servers and DNS-over-TLS.

## Install

Requires **NetworkManager** and **Flatpak**.

Download the `.flatpak` bundle from the [latest release](https://github.com/nNoidea/netwerk/releases/latest) and install it:

```bash
flatpak install ./io.github.nnoidea.Netwerk-*.flatpak
```

## Run

Launch Netwerk from your app launcher or via CLI:

```bash
flatpak run io.github.nnoidea.Netwerk
```

## Build from Source

Requires Rust (`cargo`), `make`, `python3`, `flatpak`, and GTK 4 / Libadwaita development headers.

```bash
git clone https://github.com/nNoidea/netwerk.git
cd netwerk
make install
```

## License

Licensed under the [GNU Affero General Public License v3.0 or later](LICENSE) (`AGPL-3.0-or-later`).
