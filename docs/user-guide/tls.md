# Encrypted shares (`--tls`)

```
alchemydrop share ~/Documents --tls
```

The sender serves HTTPS only on its port (plain HTTP is not offered on the same port). The certificate is created on
the sender's computer the first time, so no browser trusts it automatically. That is expected and is what the
fingerprint is for.

## The share link
```
https://192.168.1.20:47800/s/Xk3d9QaP#k=<token>&fp=<pin>
```
The part after `#` never leaves the receiver's machine in an HTTP request. `fp` is the hash of the sender's public key.
The QR code contains the same link.

## Receivers
* **`alchemydrop get`** reads `fp` from the link and accepts the connection only if the sender's public key matches
  it. Nothing else is trusted: no certificate authorities, no host name. A mismatch stops with exit code 5:
  "Certificate pin mismatch: possible interception, or the sender rotated its certificate."
  A link without `fp` is refused unless you pass `--insecure-accept-any-cert`, which prints a loud warning and gives
  no protection against someone in the middle.
* **A browser** shows a warning for the self-signed certificate. Accept it, and for sensitive files compare the
  fingerprint in the browser's certificate viewer with the one on the sender's screen (a web page cannot verify its
  own certificate, so the unlock page only reminds you).

## The sender's identity
`alchemydrop cert show` prints the full SHA-256 of the certificate (`AB:CD:...`), the short form
(`AB12-CD34-EF56-7890`) that the sender's screen shows, the pin used in links, the names and addresses the certificate
covers, and its validity.

* Stored in `<config dir>/alchemydrop/identity/` (`key.pem`, `cert.pem`, `meta.json`); the directory is private to
  your account. Set `ALCHEMYDROP_CONFIG_DIR` to use another location.
* The certificate is valid for one year. When your LAN address is not covered any more, or it expires within 30 days,
  it is re-issued with the **same key**, so existing links keep their pin.
* `alchemydrop cert rotate` creates a new key. All old links (pins) and browser exceptions stop working. It asks for
  confirmation; scripts pass `--yes`.

## What is and is not protected
Encrypted and authenticated against someone on the same Wi-Fi: the files, the token, the password and the session.
Not hidden: that a transfer happens, its size, and the sender's IP address. TLS 1.3 only; older clients cannot connect.
