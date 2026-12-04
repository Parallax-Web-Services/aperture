<?php

use Illuminate\Foundation\Application;
use Illuminate\Foundation\Configuration\Exceptions;
use Illuminate\Http\Request;
use Illuminate\Support\Facades\Route;
use Symfony\Component\HttpFoundation\Cookie;

return Application::configure(basePath: dirname(__DIR__))
    ->withRouting(using: function () {
        Route::get('/healthz', fn () => response('ready', 200, ['Content-Length' => '5']));
        Route::match(['GET', 'POST'], '/inspect/{label}', function (Request $request, string $label) {
            $response = response()->json([
                'laravel' => app()->version(),
                'sapi' => PHP_SAPI,
                'label' => $label,
                'method' => $request->method(),
                'host' => $request->getHost(),
                'scheme' => $request->getScheme(),
                'client' => $request->ip(),
                'protocol' => $request->server('SERVER_PROTOCOL'),
                'uri' => $request->server('REQUEST_URI'),
                'raw_query' => $request->server('QUERY_STRING'),
                'query' => $request->query(),
                'form' => $request->request->all(),
                'body_base64' => base64_encode($request->getContent()),
                'script' => $request->server('SCRIPT_NAME'),
            ], $request->isMethod('POST') ? 201 : 200);
            $response->headers->setCookie(Cookie::create('first', 'one'));
            $response->headers->setCookie(Cookie::create('second', 'two'));
            return $response;
        });
    })
    ->withExceptions(function (Exceptions $exceptions) {})
    ->create();
