# Receiving in a browser

Nothing to install. You need the link the sender gave you (or its QR code) and to be on the **same network**.

1. Open the link, for example `http://192.168.1.20:47800/s/Xk3d9QaP#k=...`. Scan the QR code with a phone camera.
2. If the sender set a password, enter it. Otherwise you are in straight away; the part after `#` is removed from the
   address bar once the page has used it.
3. Browse the folders. Click a file for a preview (images, video, audio, PDF, text) or the download button.
4. To get several things at once, tick the checkboxes and choose **Download selection**: you get a ZIP built on the
   fly (it starts immediately, even for huge folders). The search box finds files by name across the whole share.

## Good to know

* **It is HTTP, not HTTPS, unless the sender used `--tls`.** Browsers may label the page "Not secure". On a network you
  do not trust, ask the sender for an encrypted share (the browser then warns about the certificate; see [tls.md](tls.md)).
* **ZIP downloads cannot be resumed** by a browser. If a very large ZIP breaks, download parts of it separately or use
  [`alchemydrop get`](get.md), which resumes.
* A plain file download can be resumed by the browser's download manager (Chrome, Firefox, Edge: "Resume").
* On iPhone/iPad, big downloads go to the Files app download manager. Keep the screen on and stay on the Wi-Fi.
* Hidden files and symbolic links are never listed; if something you expect is missing, the sender may have it
  hidden or as a symlink.
* The share can end at any moment (sender stopped it, it expired, or you were disconnected): the page tells you why.
* Too many sign-in attempts (more than 5 per minute) are paused for a while.

If the page does not load at all, see [troubleshooting.md](troubleshooting.md).
