# Changelog

## 0.6.0

- Wi-Fi radar (a Radar tile on the home screen, `w`, or Radar in the menu): choose an access point and follow its
  level: HOTTER, COLDER, STEADY, a rough distance, Geiger clicks, one-point
  calibration. Passive; asking for new scans is confirmed each time and not remembered.
  Target name and BSSID hidden until shown. English and French.
- Bluetooth radar (`b`): the same hunt for a Bluetooth LE device. It asks before
  it scans, which transmits.
- Help: the radar key on the Keys page.
- Depends on `iw`; suggests `network-manager` and `bluez`; recommends `alsa-utils` or `pipewire-bin` for clicks.
- Uses network-toolbox 0.8.0 (commit 5ef3539) for the radar model and readings.

## 0.5.0

First public release, under the name ZeroNetCDP.

- Switch, port, VLAN and link from CDP and LLDP, with a history.
- Segmentation over cable or Wi-Fi: mask, hosts heard, DHCP probe, report.
- Network details, ping, DNS, TCP port and subnet scan.
- Tiled menu and a 3D help screen. English and French.
