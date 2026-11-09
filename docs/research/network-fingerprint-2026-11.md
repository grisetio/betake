# Patched Firefox against Mozilla's signed build: the network fingerprint

Date: 2026-11-09. Evidence, not requirements.

Issue: [#413](https://github.com/grisetio/live-web/issues/413), part of [#289](https://github.com/grisetio/live-web/issues/289), needed before [#381](https://github.com/grisetio/live-web/issues/381). Gate: `tests/test_camoufox_firefox_network_fingerprint.py`.

## Answers

1. **The patched build's network fingerprint equals Mozilla's signed 159.0.** This holds for TLS over TCP, the QUIC Initial ClientHello, and HTTP/2, after the normalisations listed below. It holds both undriven and when driven through the production driver with its prefs, add-ons and identity. Three gate runs in a row passed. No pref or patch change was needed.
2. **One race in the fixture had to be removed.** When an `<img>` gets a frame, `nsImageFrame` calls `imgRequest::BoostPriority` (`layout/generic/nsImageFrame.cpp:776`, `image/imgRequest.cpp:520`). If the boost lands before the request is dispatched, the HTTP/2 weight changes from 12 to 14. Whether it lands in time depends on timing, not on the build: it hit a driven run once and Mozilla's build could hit it too. The fixture's image is `hidden`, so it is still fetched but never gets a frame.
3. **HTTP/3 is reachable on loopback.** After an `Alt-Svc: h3` response, Firefox 159 sends QUIC Initials to 127.0.0.1. The gate decrypts the first flight and compares its ClientHello and transport parameters. HTTP/3 SETTINGS and QPACK were not observed, because no QUIC server answers.
4. **Camoufox 158.0.1-beta.41** has the same TLS, QUIC and HTTP/2 fingerprint and the same JA4s as Firefox 159. This is recorded for information only. It differs only in `User-Agent` (`rv:158.0`) and `Accept-Language`, both of which come from its own identity.

## Conditions

| Component | Identifier |
| --- | --- |
| Reference | Mozilla's signed Firefox 159.0, BuildID 20261022150525, run undriven with the URL |
| Candidate | Patched `snapshot-20261108232746-0007` (159.0, patches 0001–0007), run undriven with the same prefs and driven through `live_web.firefox_driver` with uBlock Origin 1.75.0 and Consent-O-Matic 1.1.5 |
| Information only | Camoufox 158.0.1-beta.41, driven through the Camoufox driver with add-ons off and `ignore_https_errors` |
| Host | macOS 26.5, Apple M4 Pro; headless and loopback only, under the shared-machine lock, with every `LIVE_WEB_*` variable unset |

Undriven runs use the driver's loopback, quiet-startup and quiet-service prefs, plus the synthetic identity's presentation prefs. A driven run uses the full driver configuration on top of those. The certificate is a throwaway P-256 end-entity certificate for `IP:127.0.0.1`, generated per run. It is trusted through `cert_override.txt` in the profile. Captures cover only connections that request the fixture's own paths; nothing else is recorded.

## Recorded fingerprint

**TLS over TCP:**

- JA4 `t13i1516h2_8daaf6152771_3cbfd9057e0d`; JA3 hash `a6d822a3f8c8542526830987918a61f9`.
- 15 cipher suites; extensions in a fixed order, ending in `encrypted_client_hello`.
- Groups: X25519MLKEM768, x25519, P-256, P-384, P-521.
- Key shares: X25519MLKEM768 (1216 bytes), x25519 (32), P-256 (65).
- ECH GREASE payload: 240 bytes.
- No SNI, because the host is an IP literal.

**QUIC:**

- JA4 `q13i0314h3_55b375c5d22e_dc5437974b47`.
- ClientHello carried in two 1252-byte Initial datagrams.
- ALPN `h3`; the same key shares as TCP; ECH GREASE payload 208 bytes.
- Transport parameters with GREASE and `version_information`.

**HTTP/2:**

- SETTINGS: `HEADER_TABLE_SIZE` 65536, `ENABLE_PUSH` 0, `INITIAL_WINDOW_SIZE` 131072, `MAX_FRAME_SIZE` 16384.
- Connection `WINDOW_UPDATE` 12517377, and 12451840 per stream.
- No PRIORITY or PRIORITY_UPDATE frames. HEADERS carry the PRIORITY flag with weight 42 for the navigation, 22 for CSS, script, fetch and XHR, and 12 for the image.
- Pseudo-headers: `:method`, `:path`, `:authority`, `:scheme`.
- `priority` header: `u=0, i` for the navigation, `u=2` for CSS and script, `u=5, i` for the image, `u=4` for fetch, none for XHR. Every request ends with `te: trailers`.

Firefox 159 ignores a server's `SETTINGS_NO_RFC7540_PRIORITIES`. It sends that setting itself only when `network.http.http2.send_NO_RFC7540_PRI` is set.

## Normalisations

Values are replaced only where Firefox's source chooses them per connection:

| Value | Kept as | Source |
| --- | --- | --- |
| Random, session ID, key-share bytes, PSK binders | length | per-handshake randomness |
| GREASE values in cipher suites, groups, extensions, versions and QUIC transport parameters | `GREASE` | RFC 8701 |
| ECH GREASE AEAD | `0x0001\|0x0003` if it is one of those | `security/nss/lib/ssl/tls13ech.c`, chosen from a random byte |
| ECH GREASE `config_id`, `enc`, payload | lengths | random per connection; the payload size is `security.tls.ech.grease_size` |
| QUIC extension order, so QUIC JA3 | sorted, JA3 `<varies>` | NSS `enableChXtnPermutation` (`security/nss/lib/ssl/ssl3ext.c:805`), which is on for neqo's connections |
| QUIC Initial destination connection ID length | `8..20` | `third_party/rust/neqo-transport/src/cid.rs:52`, biased random length |
| Fixture origin and port | `ORIGIN`, `PORT` | test fixture |

Everything else is compared exactly: order, values, flags, priorities, header values, and per-stream frames.

## Negative controls

The gate catches a changed build:

- `security.tls.ech.grease_probability=0` on the candidate produces 6 differences, all from the missing ECH extension in the TCP and QUIC ClientHellos.
- `network.http.http2.default-hpack-buffer=4096` produces 1 difference, in `HEADER_TABLE_SIZE`.

## Limits

- HTTP/3 SETTINGS, QPACK and request headers need a QUIC server; none is used here.
- The production Nix build (#307) is checked by running the same gate with `LIVE_WEB_FIREFOX_PATCHED_BROWSER_DIR` pointing at it. That run is not recorded here.
- The fixture's image priority holds only for an image without a frame. A visible image's weight depends on timing in every build.
