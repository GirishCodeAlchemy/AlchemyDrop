/** Short explanation of how a receiver checks an HTTPS share, shown next to the fingerprint. */
export function TlsHelp({ fingerprint }: { fingerprint: string }) {
  return (
    <details className="adm-tls-help">
      <summary>
        HTTPS · fingerprint <code>{fingerprint}</code>
      </summary>
      <p className="adm-muted">
        The certificate is made on this computer, so browsers will warn about it. Receivers using
        the <code>alchemydrop get</code> command are checked automatically through the link. Browser
        users can compare this fingerprint with the one shown in the certificate details before
        continuing.
      </p>
    </details>
  );
}
