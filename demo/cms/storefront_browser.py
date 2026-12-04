"""Optional Chromium checks for the disposable CMS sites."""
from urllib.parse import urljoin, urlsplit

from playwright.sync_api import expect, sync_playwright


def check_article(page, url):
    page.goto(url)
    expect(page.get_by_role("heading", name="An afternoon at the observatory", level=1)).to_be_visible()
    page.wait_for_function("""() => Array.from(document.images).some(
        image => image.src.includes('earthrise') && image.naturalWidth > 0)""")
    expect(page.get_by_text("The observatory is on my reading list.", exact=True)).to_be_visible()
    print("PASS  Chromium displayed the WordPress article, featured photo and reader comment", flush=True)


def check_store(page, url):
    page.goto(urljoin(url, "/"))
    page.get_by_role("link", name="Shop the Earthrise photographic print").click()
    expect(page.get_by_role("heading", name="Earthrise photographic print", level=1)).to_be_visible()
    with page.expect_request_finished(lambda request: request.method == "POST" and
                                      urlsplit(request.url).path.startswith("/checkout/cart/add/")) as submitted:
        page.get_by_role("button", name="Add to Cart", exact=True).click()
    response = submitted.value.response()
    if response.status >= 400:
        raise RuntimeError(f"Storefront cart submission returned {response.status}")
    # Open a second tab with the same guest session after the single form submission.
    cart = page.context.new_page()
    cart.goto(urljoin(url, "/checkout/cart/"))
    item = cart.locator(".cart.item").filter(has_text="Earthrise photographic print")
    expect(item.locator("input.qty")).to_have_value("1")
    print("PASS  Chromium added one print from the Magento product page and found it in the shopping cart", flush=True)


def check_sites(urls):
    authorities = {urlsplit(url).netloc for url in urls.values()}

    def local_resource(route):
        target = urlsplit(route.request.url)
        if target.scheme == "https" and target.netloc in authorities:
            route.continue_()
        else:
            route.abort()

    with sync_playwright() as playwright:
        browser = playwright.chromium.launch()
        try:
            context = browser.new_context(ignore_https_errors=True)
            # Restrict the self-signed demo session to its local sites and exercise a cold asset load.
            context.route("**/*", local_resource)
            failures = []

            def observe(response):
                if response.status >= 500 and len(failures) < 5:
                    failures.append(f"{response.status} {urlsplit(response.url).path}")

            context.on("response", observe)
            page = context.new_page()
            if "wordpress" in urls:
                check_article(page, urls["wordpress"])
            if "magento" in urls:
                check_store(page, urls["magento"])
            if failures:
                raise RuntimeError("Storefront resources failed: " + ", ".join(failures))
            context.close()
        finally:
            browser.close()
