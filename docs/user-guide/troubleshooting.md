# Troubleshooting

Start with `alchemydrop doctor` on the **sender**. It checks, and never changes, your network setup:

| Check | What it tells you |
|---|---|
| Network interfaces | which address is shared, and whether it is a VPN-like adapter |
| Ports | whether 47800 / 47801 are free |
| Reachable on its own LAN address | catches a local firewall that blocks even this computer |
| macOS application firewall | whether it is on, and in stealth mode |
| Other devices can reach this computer | only with `--probe` (see below) |
| Disk read speed | only with `--disk FILE` |
| TLS identity, configuration, versions | permissions, certificate addresses and expiry, where settings are loaded from |

`doctor --json` prints the same as machine-readable JSON. Exit code 1 means at least one check failed.

## The receiver cannot open the link

1. **Same network?** Phones on mobile data or a different Wi-Fi (guest vs. staff) cannot reach a private address.
2. **Client isolation.** Office and guest Wi-Fi often block device-to-device traffic. Run
   `alchemydrop doctor --probe` on the sender, open the link it prints on the other device. If nothing arrives within
   120 seconds the network probably isolates clients. AlchemyDrop does not try to get around that. Use a wired
   network, a different Wi-Fi, or a phone hotspot.
3. **macOS firewall prompt.** The first run (and sometimes after an upgrade) shows "accept incoming network
   connections?". Choose Allow. If you clicked Deny: System Settings > Network > Firewall > Options, find
   `alchemydrop` and set it to "Allow incoming connections". `doctor` shows the firewall state and what to do.
4. **VPN.** A VPN can take over the default route, so the shared address is the VPN's. `doctor` lists the interfaces;
   use `alchemydrop share --iface en0 ...` for the Wi-Fi/Ethernet one, or disconnect the VPN.
5. **Typed the link by hand?** Everything including `#k=...` matters. Prefer the QR code or copy the link.
6. **Endpoint security software** may block a new unsigned program that opens a port. Ask your IT team for an
   allow-list entry for the `alchemydrop` binary.

## "Port in use" (exit code 4)

Another program, or another `alchemydrop`, uses the port you asked for with `--port`. Drop `--port` to let it
choose the next free one, or stop the other program.

## The receiver sees "not found" or an empty list

* The link is for a share that has ended or expired, or it was copied without `#k=...` (the token).
* The item is hidden (name starts with `.`), a symbolic link, or a special file. These are never shared. Copy the
  real file into the shared folder instead of linking to it.
* The sender shared a folder, not its parent: only what is inside is visible.

## Browser says "Not secure" or warns about a certificate

HTTP shares are unencrypted and some browsers say so. With `--tls` the certificate is self-signed, so every
browser warns the first time; compare the fingerprint as described in [tls.md](tls.md) before accepting.

## Slow transfers

* Move closer to the access point or use 5 GHz Wi-Fi; wired Ethernet on both ends is fastest.
* One browser download uses one connection; for big folders use `alchemydrop get` (8 connections, resumable).
* Check the disk: `alchemydrop doctor --disk /path/to/a/big/file` reads for up to 3 seconds and prints MB/s. USB
  drives and network volumes are often the bottleneck.
* Many tiny files are slower than one big one; a ZIP does not change that.
* Laptops on battery or in low-power mode throttle Wi-Fi.

## Other

* **`doctor` says the config is broken:** `alchemydrop config list` shows the file; fix or delete it.
* **TLS identity problems:** `alchemydrop cert show`; `alchemydrop cert rotate` creates a new one (old links stop pinning).
* **More detail:** run with `-v` (info), `-vv` (debug); secrets are never printed. `--log-format json` for tools.
* **Bug reports:** include `alchemydrop --version` and `alchemydrop doctor --json` (it contains no secrets).
