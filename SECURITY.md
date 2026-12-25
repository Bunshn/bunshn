# Security

Please report vulnerabilities privately through GitHub: the repository's **Security** tab,
**Report a vulnerability**. Do not open a public issue.

In scope: `bunshn-server` (QUIC pairing, token and certificate pinning, the `--stdio` proxy, file
and folder requests, MCP tools), `bunshn-desktop`, and the phone app in `mobile/` (`bunshn://pair`
links, how the token is kept, the connection, and how replies, files and HTML pages from an agent
are shown). Agent access levels are not a security
boundary (see `docs/agent-tools.md`); an agent can do whatever its harness lets it do.
