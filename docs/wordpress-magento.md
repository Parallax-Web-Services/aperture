# WordPress and Magento demos

Run a WordPress field journal and a Magento Open Source print shop behind one Aperture HTTPS listener. Both use the gateway's named HTTP origin profile. Each site's Apache instance handles its PHP application, static assets and rewrite rules. Aperture handles public TLS, hostname routing, readiness and server status. [HTTP application hosting](http-applications.md) · [Fixture source](../demo/cms)

## Run locally

Use Linux or WSL2 with the repository Rust toolchain, Python 3, OpenSSL, Docker Engine with BuildKit, and Docker Compose v2. The first run downloads the application and database images. Building Magento also compiles its PHP extensions and installs dependencies from the release's Composer lock. The two-site fixture sets container memory limits totaling 5 GiB. Allow additional memory and disk for the build.

```sh
cargo build --locked
python3 demo/cms/run.py --serve 600
```

After verification, open the printed **wordpress** article, **magento** product and **Status** URLs. The sites use `wordpress.localhost` and `magento.localhost` on the same ephemeral port. The browser will prompt about the temporary self-signed certificates. Each site also prints a `curl` command that verifies its certificate and resolves its hostname locally.

Choose a single site to start only that application and its dependencies.

```sh
python3 demo/cms/run.py --site wordpress --serve 600
python3 demo/cms/run.py --site magento --serve 600
```

Omit `--serve` to verify and exit. Ctrl-C or the end of the serving interval removes the temporary registrations, certificates, containers, networks and data volumes. Each run gets a unique Compose project and new database credentials. Pulled images and the Magento build cache are reusable.

## What to try

| Site | Browser experience | Automated verification |
| --- | --- | --- |
| WordPress 7.1.5, PHP 8.4.28 and MySQL 8.4.13 | Open **An afternoon at the observatory**, view the featured Earthrise photograph and leave a comment. | Compares the post's REST representation with its direct Apache origin, checks the public HTTPS permalink, uploads a JPEG over the authenticated media API, reads back the exact bytes, assigns the featured image and revokes the temporary application password. A comment submitted through the public form appears once in WordPress. |
| Magento Open Source 2.4.9, PHP 8.5.13, MySQL 8.4.13 and OpenSearch 3.9.0 | Follow the shop homepage link to **Earthrise photographic print**. Click **Add to Cart**, then open the cart to see the USD 18.50 print. | Loads the product page, stylesheet and catalog photo, compares its GraphQL price and SKU with the direct origin, creates a guest cart and reads back two units after adding them. |

The combined run stops only the shop database after the cart write. The Magento probe reads the seeded SKU from MySQL, and Aperture excludes the store when that read fails. The public store returns 503 while WordPress still serves the article and its comment. After the database restarts, the runner reads the original cart and checks that it still contains two prints. [Demo runner](../demo/cms/run.py) · [Magento readiness probe](../demo/cms/magento/ready.php)

## Crash a WordPress replica under HTTPS traffic

The drill starts a disposable Compose project with one MySQL database and two WordPress web replicas behind Aperture. Once both replicas have answered and WordPress has acknowledged the baseline writes, the drill sends `SIGKILL` to the replica selected by the seed. The client keeps reading the article and publishing individually identified posts through the same TLS hostname. Omit the seed to choose one at random. The runner prints it before injecting the fault. [Drill source](../demo/cms/chaos.py) · [Netflix Chaos Monkey](https://netflix.github.io/chaosmonkey/)

```sh
cargo build --locked
python3 demo/cms/chaos.py --seed 0
```

The drill allows 12 seconds from issuing the kill to observing health exclusion. It records client errors in that interval and requires the survivor to answer the next eight requests. A fresh container gets the failed origin's loopback port. It must pass readiness within 60 seconds and take its share of new traffic. The final JSON reports the observed times and HTTP outcomes for each phase. Every POST is sent once. The runner reads the MySQL rows both while the replica is down and after replacement, checks every acknowledged post ID, rejects duplicates and counts ambiguous writes found in the database.

Two local runs on December 5, 2026 gave the following results. Readmission time starts when the runner requests the replacement.

| Seed | Killed replica | Health exclusion | Readmission | Client errors before exclusion | Acknowledged posts present once in MySQL |
| --- | --- | --- | --- | --- | --- |
| 0 | `wordpress-2` | 1.687 s | 1.903 s | Three POSTs returned 502. MySQL contained none of their receipts. | 16 of 16 |
| 1 | `wordpress-1` | 0.712 s | 2.448 s | One GET returned 502. | 19 of 19 |

This exercise measures web-replica loss on one Docker host. It keeps the gateway and MySQL writer running throughout. Independent-host loss, database promotion, media recovery and attested key release each need their own experiment. [Mixed-trust acceptance plan](trusted-core-and-burst.md#evidence-and-acceptance)

## Repeat the browser checks

The optional Chromium check opens the article, verifies that the photograph loads and finds the reader's comment. In the shop it follows the homepage link, clicks **Add to Cart** once and verifies the quantity in a second tab of the same guest session. The demo pool allows 64 simultaneous requests per origin so the browser can load Magento's theme assets in parallel. [Browser check](../demo/cms/storefront_browser.py) · [Playwright installation](https://playwright.dev/python/docs/library)

```sh
python3 -m venv target/cms-browser
target/cms-browser/bin/python -m pip install playwright==1.62.0
target/cms-browser/bin/python -m playwright install chromium
target/cms-browser/bin/python demo/cms/run.py --browser
```

Browser carts depend on both the guest session cookie and Magento's form key. When a client splits its cookies across HTTP/2 or HTTP/3 fields, Aperture joins them into a single `Cookie` field for the HTTP/1.1 origin. The gateway regression checks the exact field received over both protocols. [Gateway tests](../tests/load_balancer.py) · [HTTP/2 cookie handling](https://www.rfc-editor.org/rfc/rfc9113.html#section-8.2.3) · [HTTP/3 field compression](https://www.rfc-editor.org/rfc/rfc9114.html#section-4.2.1)

## Deployment scope

Aperture runs as a native process. Docker supplies disposable, per-site origins and data services for these demos. Only the origin HTTP ports publish on IPv4 loopback. Each database connects to its site's internal data network, and only the Magento site has access to its search service. Hostnames begin parked and bind after installation, page warmup and a passing live probe. An existing isolated WordPress or Magento HTTP origin can use the same gateway configuration. [Compose configuration](../demo/cms/compose.yaml) · [Connect an existing site](http-applications.md#connect-a-site)

The store uses Magento's public 2.4.9 core source distribution and its bundled catalog inventory implementation. The proof stops at a guest cart. Order placement, payment, Commerce-only modules, third-party extensions, administration, cron and multi-host availability require separate qualification. WordPress plugin compatibility and persistent backup/restore also remain outside the demo. [Magento source release](https://github.com/magento/magento2/releases/tag/2.4.9) · [Adobe system requirements](https://experienceleague.adobe.com/en/docs/commerce-operations/installation-guide/system-requirements) · [WordPress requirements](https://wordpress.org/about/requirements/)

The journal and shop use NASA's Apollo 8 photograph **Earthrise**, image AS08-14-2383, taken on December 24, 1968. [NASA image record](https://images.nasa.gov/details/as08-14-2383) · [NASA media guidelines](https://www.nasa.gov/nasa-brand-center/images-and-media/) · [Demo artifact provenance](software-provenance.md#wordpress-and-magento-fixtures)
