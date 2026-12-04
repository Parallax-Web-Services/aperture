from secrets import token_hex

from django.conf import settings
from django.core.wsgi import get_wsgi_application
from django.http import HttpResponse
from django.urls import path
from django.views.decorators.http import require_POST

settings.configure(
    SECRET_KEY=token_hex(32),
    ROOT_URLCONF=__name__,
    ALLOWED_HOSTS=["django.apps.test"],
    SECURE_PROXY_SSL_HEADER=("HTTP_X_FORWARDED_PROTO", "https"),
)


@require_POST
def echo(request):
    return HttpResponse(request.body, status=201, content_type="application/octet-stream", headers={
        "X-Site": "django",
        "X-Site-Host": request.get_host(),
        "X-Site-Scheme": request.scheme,
        "X-Site-Client": request.headers.get("X-Forwarded-For", ""),
        "X-Site-Query": request.META["QUERY_STRING"],
    })


def health(request):
    request.get_host()
    return HttpResponse(status=204)


urlpatterns = [
    path("healthz", health),
    path("", lambda request: HttpResponse("django\n", content_type="text/plain")),
    path("echo", echo),
]
application = get_wsgi_application()
