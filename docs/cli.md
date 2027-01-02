# Aperture CLI

## Start here

In a trusted Laravel, WordPress or static project, run one command.

```sh
aperture serve
```

Open the **Site** URL printed in your terminal. Press **Ctrl+C** to stop. Use the **Status** URL to see requests and worker health, or run `aperture status` in another terminal. If the usual ports are busy, Aperture chooses free ones and prints the matching status command.

### Zefram

Run `composer run setup` once in a new checkout. For everyday development, start Aperture, Vite, the queue and the Laravel log viewer together.

```sh
composer run dev
```

For the web server alone, run `./aperture serve` after building the frontend. On Windows, use `.\aperture.cmd serve`. You can also run `./aperture link` to preview the project over HTTPS.

### Standalone installation

Run this once on Linux, inside WSL 2 or on a Mac with a running Lima VM.

```sh
curl -fsSL https://aperture.parallax.link/install | sh
```

The [installer](https://aperture.parallax.link/install) checks the archive's SHA-256 and installs the command under `~/.local/bin` for your user. If your shell cannot find the command, put `export PATH="$HOME/.local/bin:$PATH"` in your shell profile and reopen the terminal.

### Parallax CLI

[Parallax CLI](https://gitlab.com/parallax-web-services/cli) includes Aperture alongside Slipstream. Use `./aperture serve` in a CLI checkout or `vendor/bin/aperture serve` in a Composer application. The first run downloads the verified runtime. Later projects reuse that copy. For an offline build, set `APERTURE_BIN` to the absolute path of your Linux executable.

### Platform requirements

| Your machine | Where Aperture runs |
| --- | --- |
| Linux x86-64 or ARM64 | Directly on Linux with glibc 2.34 or later, curl and tar. |
| Windows | Inside your default WSL 2 Linux distribution. Run the Linux commands there or use the included `aperture.cmd` launcher from Windows. |
| macOS on Intel or Apple silicon | Inside the running [Lima](https://lima-vm.io/) Linux VM named `default`. Set `LIMA_INSTANCE` to choose another instance. Share the project and launcher at the same absolute paths. |

Install the site's dependencies inside the Linux environment. PHP previews require PHP 8 or later and the extensions your app needs. For a Mac, make sure the app can write its cache and storage in the VM. Keep local databases separate from production. Static previews require Bubblewrap (`bwrap`) with `--ro-bind-fd` support and unprivileged user namespaces.

## Preview your site

Run `aperture serve` at the project root. Aperture prints what it found and the directory it uses. Run PHP projects only if you trust them. They run as your user and use the database and services configured in the project.

| Project | What Aperture looks for | What it serves |
| --- | --- | --- |
| Laravel | `artisan`, `bootstrap/app.php`, `public/index.php` and installed Composer dependencies | The front controller under `public` and public assets. |
| WordPress | A standard single-site installation with WordPress core, `wp-config.php` and a development database | Permalinks, login, admin, REST and public assets. Home and site URLs use the preview address for the request. |
| Static | One `index.html` in `dist`, `build` or `public`, or a plain static folder with its own `index.html` | The chosen directory in a [read-only sandbox](static-sites.md). Keep private files outside it. |

If several build folders match, name the one you want. If there is no project, Aperture shows a welcome page. Use `aperture serve --welcome` to skip detection. An incomplete PHP installation stops with setup instructions.

To select a site yourself, choose one command.

```sh
aperture serve dist
aperture serve --laravel .
aperture serve --wordpress .
```

The development server uses a private PHP process on loopback. Its readiness check runs without booting your app. Check a page in the browser to verify database access and application behavior. Use [isolated PHP-FPM workers](php-fpm.md) for hosting.

### Local HTTPS

```sh
aperture link shop
```

Open the printed URL, usually `https://shop.localhost:8443`. Without a name, Aperture uses the folder name. Configure mkcert for browser trust or use the self-signed certificate for local checks. See [local HTTPS](local-https.md) for trust setup and custom `.test` names.

### Existing Nginx and Apache files

Point Aperture at the existing file for one static site. It reads the file directly and reports unsupported directives with their line numbers. Use a separate port to preview alongside the current server.

```sh
aperture serve --config site.conf --port 9000
```

Check [supported directives and limits](configuration-compatibility.md) before using a real site. This preview supports a single HTTP site. Includes, custom rewrites, TLS directives and PHP handlers are outside the current profile.

## Change ports

Change the site port with `--port` or `-p`. Use `--admin-port` for the status page. Port `0` asks the OS to pick a free port. A port you specify with a flag or environment variable stays fixed. If the status port changes, use the command printed at startup.

```sh
aperture serve public --port 9000 --admin-port 9001
```

In another terminal, use the same administration port.

```sh
aperture status --admin-port 9001
```

## Run a gateway

Point Aperture at an existing [pool file](load-balancing.md#configure-a-pool). It monitors changes while serving requests.

```sh
aperture serve --config pool.json
```

To [park a hostname](virtual-hosts.md), use a dedicated registry outside your published files. The first command creates the directory. The second starts the gateway with that registry.

```sh
aperture vhost add shop.test --registry hosts
aperture serve --registry hosts
```

For service units, keep using the native binary with the configured `APERTURE_*` environment and piped output. Existing `vhost:add` and `vhost:bind` commands retain their JSON contracts.

## Find a command

```sh
aperture --help
aperture help serve
aperture help vhost add
aperture --version
```

## Build from source

From an Aperture checkout on Linux, install the Rust toolchain specified in [rust-toolchain.toml](../rust-toolchain.toml), a C toolchain and CMake. Cargo installs all four binaries together.

```sh
cargo install --locked --path .
```
