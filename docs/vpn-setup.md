# Gluetun VPN setup

KodiYT-Remote uses Gluetun as the privileged VPN and firewall boundary. The Go backend runs inside Gluetun's Docker network namespace, so it has no independent non-VPN route. The application gate opens only after the Gluetun control API reports the VPN running and its health server returns healthy.

## 1. Prepare deployment secrets

```sh
cp .env.vpn.example .env.vpn
docker run --rm qmcgaw/gluetun genkey
```

Put the generated key in `GLUETUN_CONTROL_API_KEY`. For NordVPN, `OPENVPN_USER` and `OPENVPN_PASSWORD` must be the service credentials from NordVPN's manual connection setup, not the normal Nord Account password.

Alternatively, open **Settings → VPN safety gateway**, drop a NordVPN OpenVPN `.ovpn` profile into **NordVPN OpenVPN profile**, and copy the generated `.env.vpn` text. The profile is parsed locally in the browser and is not uploaded or saved. Replace the two NordVPN service credential placeholders before starting Docker. The importer uses the profile's server hostname and transport protocol.

Choose a NordVPN UDP profile unless the network blocks UDP; OpenVPN over UDP is generally faster and avoids TCP-over-TCP overhead for downloads. A TCP profile is useful as a fallback on restrictive networks.

Review `FIREWALL_OUTBOUND_SUBNETS`. It must include only the LAN ranges the isolated backend needs for Kodi, local indexers, or local storage services.

The VPN deployment also runs Jackett at <http://localhost:9117> through Gluetun. The bundled 1337x and TheRARBG definitions, Jackett API key discovery, and separate Torznab endpoints are configured automatically; no Jackett UI setup is required. A legacy managed aggregate endpoint is migrated on startup so a slow source cannot hold back faster results. Only configure `JACKETT_API_KEY` in `.env.vpn` if you intentionally want to override the discovered key.

## 2. Start the isolated stack

```sh
docker compose --env-file .env --env-file .env.vpn -f compose.yml -f compose.vpn.yml up -d --build
```

The first file supplies application settings such as `KODIYT_MEDIA_ROOT`; the second supplies the private VPN credentials and may override ordinary settings when necessary. `make docker-vpn-up` uses the same ordering.

The override:

- grants `NET_ADMIN` and `/dev/net/tun` only to Gluetun;
- explicitly keeps Gluetun's built-in firewall enabled;
- places the media backend in `network_mode: service:gluetun`;
- keeps the control and health APIs on loopback inside that shared namespace;
- leaves the browser-facing Node service outside the privileged namespace;
- routes the Node gateway to the media backend through Gluetun's Compose address.

Torrenting is fail-closed at three layers: the backend requires VPN protection, the torrent supervisor requires both a healthy gate and the shared Gluetun namespace attestation, and Gluetun's firewall blocks traffic if the tunnel drops. The base Compose stack can browse and queue requests, but it cannot create a torrent client.

## 3. Enable the application gate

Open **Settings → VPN safety gateway** and enter:

- Control URL: `http://127.0.0.1:8000`
- Health URL: `http://127.0.0.1:9999`
- Authentication: `API key`
- Control API key: the value of `GLUETUN_CONTROL_API_KEY`

Enable **Connect Gluetun and require its gate for acquisition**, then select **Save and connect**. Use **Test gateway** to verify health and the VPN public IP.

The UI deliberately cannot edit provider credentials, Docker capabilities, tunnel devices, LAN firewall exceptions, or shared-network topology. Those settings can weaken or bypass the kill switch and therefore remain deployment-owned.

References: [Gluetun control server](https://github.com/qdm12/gluetun-wiki/blob/main/setup/advanced/control-server.md), [Gluetun healthcheck](https://github.com/qdm12/gluetun-wiki/blob/main/faq/healthcheck.md), and [Gluetun container networking](https://github.com/qdm12/gluetun-wiki/blob/main/setup/connect-a-container-to-gluetun.md).
