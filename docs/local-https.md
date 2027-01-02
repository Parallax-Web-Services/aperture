# Local HTTPS

Run this in a trusted Laravel, WordPress or static project.

```sh
aperture link
```

Open the **Site** URL. A folder named `My Shop` becomes `https://my-shop.localhost:8443` when that port is free. Aperture picks another port if needed. Press **Ctrl+C** to stop the preview.

Use [the same project layout as `aperture serve`](cli.md). PHP runs under your account, so use a development copy of the app and its database. Static sites use the read-only worker. The site and its status page listen on loopback only.

## Choose a name

A short name gets a `.localhost` suffix. To preview your project at `https://shop.localhost:9443`, run the following command.

```sh
aperture link shop --port 9443
```

If you already have local DNS or a hosts entry mapping `shop.test` to `127.0.0.1`, use that name directly.

```sh
aperture link shop.test
```

Aperture leaves DNS and the hosts file alone. If your client cannot resolve `shop.localhost`, map that name to `127.0.0.1` where your browser runs. Open the printed name and port. The server checks both the TLS name and the HTTP authority.

## Trust the certificate

For browser development, install [mkcert](https://github.com/FiloSottile/mkcert) and review its local certificate authority setup. If you want your machine to trust that authority, run this once and restart the preview.

```sh
mkcert -install
```

Aperture uses mkcert when available and never installs a trust root itself. Keep the private CA key on your development machine. When your browser runs outside WSL, its trust store may be separate from the one inside WSL.

Without mkcert, Aperture uses OpenSSL to create a self-signed certificate. Browsers will warn about it. For a command-line check, use the public certificate path printed by Aperture. This example uses the default cache and the `shop` command above.

```sh
curl --resolve shop.localhost:9443:127.0.0.1 \
  --cacert "${XDG_DATA_HOME:-$HOME/.local/share}/parallax/aperture/https/shop.localhost/self.pem" \
  https://shop.localhost:9443/
```

Each name has a private certificate directory outside your project. Aperture uses OpenSSL to check cached pairs and renews certificates with less than a day left. A new mkcert authority also triggers renewal. Keep private keys out of source control.

## Check status

Run `aperture status` in another terminal or use the status command printed at startup if the default port was busy. The status listener uses a separate local HTTP address.
