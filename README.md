# ZeroNetCDP

Which switch port is the CardputerZero plugged into? Shows the switch, port,
VLAN and link announced by CDP and LLDP on the Ethernet port, and keeps a
history. A Rust app of the ZeroStack family for Gh0st OS, built on its SDK.

## Menu

Six tiles over a demo backdrop, each showing what it knows: the switch port and
VLAN, the address, the DHCP result, the number of neighbors heard. Arrows and
Enter, or the letters below. It moves for four seconds after a key or news, then
holds still so the processor can sleep.

## Segment

Over the cable or Wi-Fi: the first row changes the adapter, as the last row of
Tools does. What the port or network lets through: the mask (/32 means an isolated device), the hosts
heard by ARP, and any DHCP answer. The probe sends a DHCP Discover, takes no
lease, and lists every server that offers with its delay; two servers are
flagged. The report can be saved as Markdown in `~/.local/share/zeronetcdp/`.

## Network and tools

The adapters with address, mask, gateway, DNS, link and Wi-Fi association.
Ping, DNS lookup, TCP port and subnet scan (up to /22) need no privilege, but they do send packets, so the app
asks first and records each test in `~/.local/share/zeronetcdp/active.log`.

## Two programs

- `zeronetcdp`, the app: no privileges, runs in the Gh0st sandbox.
- `zeronetcdp-helper`, a systemd service started when the app connects: holds
  `CAP_NET_RAW`, listens on the wired and Wi-Fi adapters with a kernel filter that lets only
  CDP, LLDP, ARP and DHCP through, and sends one thing only: a DHCP Discover it builds itself, at most
  one every five seconds, when asked.

Any app of a user in the `zeronetcdp` group can open the socket; it gets those
frames and can ask for the probe, nothing else.

## Build and install

    rustup target add aarch64-unknown-linux-musl
    ./build-deb.sh                     # needs dpkg-deb
    # copy the .deb to the device, then there:
    sudo apt install ./zeronetcdp_0.5.0_arm64.deb
    sudo reboot                        # the new group counts from the next login

## Keys

Up and Down (F and X), Enter to open, Esc to go back, `p` port, `s` segment, `n`
network, `t` tools, `j` history, `h` help, `l` French or English.

## Help

`h` opens a short demo in the family's style, with the CardputerZero in 3D:
the HUB slider, the cable in the network port, then what to read. Left and
right turn the six pages, `m` stops the music. It animates only while on
screen. Model, effects and chiptune come from
[zerostack-cardputer3d](https://github.com/sukoshi1507/zerostack-cardputer3d) (MIT).

## Tests

    cargo test

They run on a PC: filter, relay, adapters, history, screens and the help. Capturing
needs the privilege and is tried on the device.

## Layout

`src/` is the app and its helper; `crates/netcore` holds the CDP, LLDP, DHCP
and ARP parsers, the tests it can run, the history and the report.

## Licence

MIT. Interface in English and French.
