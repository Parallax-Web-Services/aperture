# Aperture CLI

## Start here

Already in a Zefram project? After `composer run setup`, run this from the project root.

```sh
./aperture serve
```

Open the **Site** URL. Press **Ctrl+C** to stop the gateway and the local PHP process. You can run `./aperture status` in another terminal to see requests and worker health.

### Standalone installation

For Linux x86-64 or WSL with glibc 2.34 or later, curl and tar, install to your own account.

```sh
curl -fsSL https://aperture.parallax.link/install | sh
```

The [installer](https://aperture.parallax.link/install) verifies the archive’s SHA-256 and links the executables into `~/.local/bin`. If your shell cannot find them, add `export PATH="$HOME/.local/bin:$PATH"` to your shell profile and reopen your terminal.

```sh
aperture serve
```

Open the **Site** or **Status** URL printed in the terminal. Aperture tries ports 8080 and 8081 first and picks a free port if either is busy. A plain `aperture serve` in a clean shell keeps the files in your current directory private. Stop it before starting another example on the same ports.

### Parallax CLI

[Parallax CLI](https://gitlab.com/parallax-web-services/cli) includes Aperture alongside Slipstream. Use `./aperture` in a CLI checkout or `vendor/bin/aperture` in a Composer application. The launcher downloads the verified Linux build on first use and reuses it across projects. If you already built Aperture, set `APERTURE_BIN` to the absolute path of the native executable.

## Preview your site

For a static build, choose the public folder containing `index.html`. Only put files intended for publication there. Aperture starts a [read-only sandbox](static-sites.md) using Bubblewrap and checks the index before printing the URL.

```sh
aperture serve public
```

For a trusted Laravel project, run this where you would run Artisan. Install the project's dependencies, build the frontend and check the `/up` health route first.

```sh
aperture serve --laravel .
```

Aperture runs PHP’s development server as your user on a private loopback port. This mode is for local development. Use [isolated PHP-FPM workers](php-fpm.md) for hosting.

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
