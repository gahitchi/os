# Test certificates (never trusted by Alaya itself)

A root and a server certificate for `alaya.test` and `*.alaya.test`,
made with OpenSSL for the tests of `alaya-tls` and the build tools' test
internet (`xtask/src/testnet.rs`). The server's private key is here on
purpose (`test-leaf-n.hex`, `test-leaf-d.hex`): it protects nothing.
Alaya trusts only the roots in `tls/roots/`; the test root is given to a
connection only by the boot checks.

- `test-root.der`: "Alaya test root", RSA 2048, valid 20 years.
- `test-leaf.der`: `alaya.test`, RSA 2048, signed by the root with
  SHA-256.
