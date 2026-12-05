"""Serve real WordPress and Magento sites through a disposable local Aperture gateway."""
import argparse
import base64
from contextlib import ExitStack, closing
from html.parser import HTMLParser
import http.client
import json
import os
from pathlib import Path
import secrets
import signal
import subprocess
import sys
import tempfile
import time
from urllib.parse import urlencode, urlsplit

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parents[1] / "tests"))
from streaming import BINARY, request
from vhosts import certificate, environment, gateway, tls_connection

POST = "/observatory-field-notes/"
PRODUCT = "/earthrise-print.html"
SKU = "APERTURE-EARTHRISE"
SITES = {"wordpress": (POST, "/wp-json/wp/v2/types/post"), "magento": (PRODUCT, "/aperture-ready.php")}


def require(ok, message):
    if not ok:
        raise RuntimeError(message)


def eventually(check, message, seconds=40):
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline:
        try:
            if check():
                return
        except (OSError, http.client.HTTPException):
            pass
        time.sleep(0.25)
    raise RuntimeError(message)


class Fixture:
    def __init__(self):
        self.project = "aperture-cms-" + secrets.token_hex(6)
        self.env = {**os.environ, "DOCKER_BUILDKIT": "1"}
        for prefix in ("DEMO_WP", "DEMO_SHOP"):
            for role in ("_PASSWORD", "_ROOT_PASSWORD"):
                self.env[prefix + role] = secrets.token_hex(32)

    def compose(self, *args, stdin=None, timeout=90, quiet=False):
        command = ["docker", "compose", "-p", self.project, "-f", str(HERE / "compose.yaml"), *args]
        result = subprocess.run(command, cwd=HERE, env=self.env, stdin=stdin,
                                stdout=subprocess.PIPE if quiet else None, check=True, timeout=timeout)
        return result.stdout.decode().strip() if quiet else None

    def origin(self, name):
        address = self.compose("port", name, "80", quiet=True)
        host, port = address.rsplit(":", 1)
        require(host == "127.0.0.1", f"{name} expected a loopback-only origin, got {address}")
        return int(port)

    def php(self, site, script, public_url):
        # The scripts enter through CLI stdin. They have no public HTTP endpoint.
        with (HERE / script).open("rb") as source:
            return self.compose("exec", "-T", "--user", "www-data", "-e", f"DEMO_ORIGIN={public_url}",
                                site, "php", stdin=source, quiet=True, timeout=600)


class Site:
    def __init__(self, name, port, origin, cert):
        self.name = name
        self.host = f"{name}.localhost"
        self.authority = f"{self.host}:{port}"
        self.url = f"https://{self.authority}"
        self.port, self.origin, self.cert = port, origin, cert

    def fetch(self, path, *, direct=False, method="GET", body=None, headers=None):
        fields = {"Host": self.authority, **(headers or {})}
        with ExitStack() as stack:
            if direct:
                client = stack.enter_context(closing(http.client.HTTPConnection("127.0.0.1", self.origin, timeout=90)))
                fields["X-Forwarded-Proto"] = "https"
            else:
                client, _ = stack.enter_context(tls_connection(self.port, self.host, self.cert))
            client.request(method, path, body=body, headers=fields)
            with client.getresponse() as reply:
                return reply.status, reply.headers, reply.read()

    def json(self, path, **kwargs):
        code, _, body = self.fetch(path, **kwargs)
        require(code == 200, f"{self.name} {path} returned {code}")
        return json.loads(body)

    def graphql(self, query, variables=None, *, direct=False):
        reply = self.json("/graphql", method="POST", direct=direct,
                          body=json.dumps({"query": query, "variables": variables or {}}),
                          headers={"Content-Type": "application/json"})
        require("errors" not in reply, f"Magento GraphQL failed: {reply.get('errors')}")
        return reply["data"]


def install(fixture, site):
    print(f"Installing {site.name} at {site.url}", flush=True)
    credential = None
    if site.name == "wordpress":
        eventually(lambda: site.fetch("/wp-includes/css/dashicons.min.css", direct=True)[0] == 200,
                   "WordPress Apache did not finish preparing its release")
        credential = json.loads(fixture.php("wordpress", "wordpress.php", site.url))
    else:
        fixture.php("magento", "magento/install.php", site.url)
        fixture.php("magento", "magento/product.php", site.url)
        cli = ["exec", "-T", "--user", "www-data", "magento", "php", "bin/magento"]
        fixture.compose(*cli, "indexer:reindex", timeout=300, quiet=True)
        fixture.compose(*cli, "setup:static-content:deploy", "-f", "--area", "frontend",
                        "--theme", "Magento/luma", "en_US", timeout=600, quiet=True)
        fixture.compose("exec", "-T", "--user", "www-data", "magento", "touch", "var/aperture-installed")
    code, _, _ = site.fetch(SITES[site.name][0], direct=True)
    require(code == 200, f"{site.name} direct page warmup returned {code}")
    return credential


def wordpress(site, credential):
    path = "/wp-json/wp/v2/posts?slug=observatory-field-notes&_fields=id,link,title,content"
    posts = site.json(path)
    require(posts == site.json(path, direct=True) and len(posts) == 1, "WordPress REST and direct origin disagree")
    post = posts[0]
    require(post["title"]["rendered"] == "An afternoon at the observatory" and post["link"] == site.url + POST,
            "WordPress lost the published title or public HTTPS permalink")
    basic = base64.b64encode(("demo-editor:" + credential["password"]).encode()).decode()
    auth = {"Authorization": "Basic " + basic}
    photo = (HERE / "magento/earthrise.jpg").read_bytes()
    code, _, body = site.fetch("/wp-json/wp/v2/media", method="POST", body=photo, headers={
        **auth, "Content-Type": "image/jpeg", "Content-Disposition": 'attachment; filename="earthrise.jpg"',
    })
    require(code == 201, f"WordPress media upload returned {code}")
    media = json.loads(body)
    require(media["source_url"].startswith(site.url + "/wp-content/uploads/"), "Unexpected WordPress media origin")
    code, _, served = site.fetch(urlsplit(media["source_url"]).path)
    require(code == 200 and served == photo, "WordPress media did not match the uploaded bytes")
    updated = site.json(f"/wp-json/wp/v2/posts/{post['id']}", method="POST", headers={
        **auth, "Content-Type": "application/json",
    }, body=json.dumps({"featured_media": media["id"]}))
    require(updated["featured_media"] == media["id"], "WordPress did not attach the photo")
    revoked = site.json("/wp-json/wp/v2/users/me/application-passwords/" + credential["uuid"],
                        method="DELETE", headers=auth)
    require(revoked["deleted"], "WordPress did not revoke the demo upload credential")
    code, _, page = site.fetch(POST)
    require(code == 200 and b"We opened the dome at dusk" in page, "WordPress failed to render its post")
    # Submit once. A redirect must point to the persisted comment on the same public article.
    comment = "The observatory is on my reading list."
    form = urlencode({"author": "Demo reader", "email": "reader@example.invalid",
                      "comment_post_ID": post["id"], "comment": comment})
    code, headers, _ = site.fetch("/wp-comments-post.php", method="POST", body=form,
                                  headers={"Content-Type": "application/x-www-form-urlencoded"})
    require(code in (302, 303) and headers.get("Location", "").startswith(post["link"] + "#comment-"),
            f"WordPress comment returned {code} and Location {headers.get('Location')}")
    comments = site.json(f"/wp-json/wp/v2/comments?post={post['id']}")
    require(sum(comment in row["content"]["rendered"] for row in comments) == 1, "WordPress comment was not saved once")
    print("PASS  WordPress rendered the article, matched its REST origin, served the uploaded photo and saved a comment", flush=True)


class Stylesheets(HTMLParser):
    def __init__(self):
        super().__init__()
        self.urls = []

    def handle_starttag(self, tag, attrs):
        fields = dict(attrs)
        if tag == "link" and "stylesheet" in (fields.get("rel") or "").split() and fields.get("href"):
            self.urls.append(fields["href"])


def magento(site):
    code, _, page = site.fetch(PRODUCT)
    require(code == 200 and b"Earthrise photographic print" in page and SKU.encode() in page,
            f"Magento did not render the seeded product (HTTP {code})")
    styles = Stylesheets()
    styles.feed(page.decode())
    css = next((u for u in styles.urls if u.startswith(site.url + "/static/")), None)
    require(css, "Magento storefront did not link a stylesheet at its public HTTPS origin")
    code, headers, data = site.fetch(urlsplit(css).path)
    require(code == 200 and "text/css" in headers.get("Content-Type", "") and data, "Magento stylesheet did not load")
    catalog = """query($sku: String!) { products(filter: {sku: {eq: $sku}}) { items {
      sku name image { url } price_range { minimum_price { final_price { value currency } } } } } }"""
    result = site.graphql(catalog, {"sku": SKU})
    require(result == site.graphql(catalog, {"sku": SKU}, direct=True), "Magento catalog differs from direct origin")
    items = result["products"]["items"]
    require(len(items) == 1 and items[0]["sku"] == SKU and
            items[0]["price_range"]["minimum_price"]["final_price"] == {"value": 18.5, "currency": "USD"},
            "Magento catalog did not return the seeded price")
    image = items[0]["image"]["url"]
    require(image.startswith(site.url + "/media/catalog/product/") and "earthrise" in image, "Missing Magento catalog image")
    code, headers, photo = site.fetch(urlsplit(image).path)
    require(code == 200 and "image/jpeg" in headers.get("Content-Type", "") and photo.startswith(b"\xff\xd8"),
            "Magento product photo did not load")
    cart = site.graphql("mutation { createGuestCart { cart { id } } }")["createGuestCart"]["cart"]["id"]
    add = """mutation($id: String!, $sku: String!) {
      addProductsToCart(cartId: $id, cartItems: [{sku: $sku, quantity: 2}]) { user_errors { message } } }"""
    errors = site.graphql(add, {"id": cart, "sku": SKU})["addProductsToCart"]["user_errors"]
    require(not errors, f"Magento cart rejected the product: {errors}")
    check_cart(site, cart)
    print("PASS  Magento rendered its product, CSS and photo, matched its catalog origin and saved two prints in a guest cart", flush=True)
    return cart


def check_cart(site, cart):
    read = """query($id: String!) { cart(cart_id: $id) { itemsV2 { items { quantity product { sku } } } } }"""
    expected = [{"quantity": 2, "product": {"sku": SKU}}]
    require(site.graphql(read, {"id": cart})["cart"]["itemsV2"]["items"] == expected, "Magento cart readback differs")


def database_outage(fixture, sites, cart, admin):
    ready = "/_aperture/sites/magento/ready"
    fixture.compose("stop", "--timeout", "5", "magento-db")
    eventually(lambda: request(admin, "HEAD", ready)[0] == 503, "Magento stayed eligible without its database")
    require(sites["magento"].fetch(PRODUCT)[0] == 503, "Offline store did not return 503")
    code, _, article = sites["wordpress"].fetch(POST)
    require(code == 200 and b"The observatory is on my reading list." in article,
            "WordPress lost its published comment during the store outage")
    fixture.compose("start", "magento-db")
    eventually(lambda: request(admin, "HEAD", ready)[0] == 204, "Magento did not recover with its database", seconds=90)
    check_cart(sites["magento"], cart)
    print("PASS  Store database outage returned 503, WordPress served 200, original guest cart survived recovery", flush=True)


def start_sites(stack, scratch, origins):
    env = environment(scratch)
    live = scratch / "live"
    live.mkdir()
    certs, backends = {}, []
    for name, origin_ports in origins.items():
        host = f"{name}.localhost"
        certs[name] = certificate(live / host, host)
        for index, port in enumerate(origin_ports, 1):
            backends.append({"name": f"{name}-{index}", "site": name, "application_host": host,
                             "address": f"127.0.0.1:{port}", "health_path": SITES[name][1]})
    pool = scratch / "pool.json"
    pool.write_text(json.dumps({"mode": "round_robin", "max_in_flight_per_backend": 64, "backends": backends}))
    env.update(APERTURE_BALANCER_CONFIG=str(pool), APERTURE_CERTBOT_LIVE_DIR=str(live))
    for name in origins:
        subprocess.run([BINARY, "vhost:add", f"{name}.localhost"], env=env, check=True, capture_output=True, timeout=5)
    _, ports = gateway(stack, env)
    env["APERTURE_ADMIN_PORT"] = str(ports["admin"])
    sites = {name: Site(name, ports["stream"], addresses[0], certs[name]) for name, addresses in origins.items()}
    return sites, ports["admin"], env


def bind_site(site, admin, env):
    eventually(lambda: request(admin, "HEAD", f"/_aperture/sites/{site.name}/ready")[0] == 204,
               f"Aperture did not admit {site.name}")
    subprocess.run([BINARY, "vhost:bind", site.host, "--site", site.name], env=env, check=True, timeout=5,
                   stdout=subprocess.DEVNULL)


def run(names, seconds, browser_check=None):
    require(BINARY.is_file(), "Build the gateway with cargo build --locked before running the demos")
    fixture = Fixture()
    print(f"Starting disposable project {fixture.project}", flush=True)
    with ExitStack() as stack:
        scratch = Path(stack.enter_context(tempfile.TemporaryDirectory(prefix="aperture-cms-")))
        stack.callback(fixture.compose, "down", "--volumes", "--timeout", "5")
        if "magento" in names:
            fixture.compose("build", "magento", timeout=1800)
        fixture.compose("up", "-d", "--no-build", *names, timeout=900)
        sites, admin, env = start_sites(stack, scratch, {name: [fixture.origin(name)] for name in names})
        cart = None
        for name, site in sites.items():
            credential = install(fixture, site)
            bind_site(site, admin, env)
            if name == "wordpress":
                wordpress(site, credential)
            else:
                cart = magento(site)
        code, data = request(admin, "GET", "/server-status?format=json")
        require(code == 200 and {r["name"] for r in json.loads(data)["backends"] if r["answered"] > 0} ==
                {f"{name}-1" for name in names}, "Server status did not credit the selected sites")
        print("PASS  Aperture server status recorded replies from each selected origin", flush=True)
        if len(sites) == 2:
            database_outage(fixture, sites, cart, admin)
        if browser_check:
            browser_check({name: site.url + SITES[name][0] for name, site in sites.items()})
        if seconds:
            for name, site in sites.items():
                print(f"{name}  {site.url}{SITES[name][0]}\n"
                      f"  curl --noproxy '*' --cacert {site.cert} --resolve {site.authority}:127.0.0.1 "
                      f"{site.url}{SITES[name][0]}")
            print(f"Status     http://127.0.0.1:{admin}/server-status\nServing for {seconds}s", flush=True)
            time.sleep(seconds)


def terminate(_signum, _frame):
    raise SystemExit(1)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--site", choices=("both", *SITES), default="both")
    parser.add_argument("--browser", action="store_true", help="also verify the selected sites in Chromium")
    parser.add_argument("--serve", metavar="SECONDS", type=int, default=0)
    args = parser.parse_args()
    if not 0 <= args.serve <= 3600:
        parser.error("--serve must be between 0 and 3600 seconds")
    browser_check = None
    if args.browser:
        try:
            from storefront_browser import check_sites as browser_check
        except ModuleNotFoundError as error:
            if error.name != "playwright":
                raise
            parser.error("--browser requires Playwright. See docs/wordpress-magento.md for setup.")
    signal.signal(signal.SIGTERM, terminate)
    run(tuple(SITES) if args.site == "both" else (args.site,), args.serve, browser_check)
