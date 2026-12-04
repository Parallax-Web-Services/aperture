<?php

use Illuminate\Foundation\Application;
use Illuminate\Foundation\Configuration\Exceptions;
use Illuminate\Http\Request;
use Illuminate\Support\Facades\Route;
use Symfony\Component\HttpFoundation\Cookie;

return Application::configure(basePath: dirname(__DIR__))
    ->withRouting(using: function () {
        Route::get('/healthz', fn () => response('ready', 200, ['Content-Length' => '5']));
        // Each sandbox keeps its own bounded record of actual POST executions for the rollout proof.
        Route::match(['GET', 'POST'], '/rollout/receipts', function (Request $request) {
            $write = $request->isMethod('POST');
            $id = $write ? $request->getContent() : '';
            abort_if($write && !preg_match('/\A[a-zA-Z0-9_-]{1,48}\z/', $id), 400);
            $file = fopen(storage_path('rollout-receipts'), 'c+b');
            try {
                abort_unless(flock($file, LOCK_EX), 503);
                $records = stream_get_contents($file, 16385);
                $append = $records === '' ? bin2hex(random_bytes(8))."\n" : '';
                if ($write) {
                    $append .= $id."\n";
                }
                abort_if(strlen($records) + strlen($append) > 16384, 507);
                if ($append !== '') {
                    abort_unless(fwrite($file, $append) === strlen($append) && fflush($file), 507);
                }
                $receipts = explode("\n", rtrim($records.$append, "\n"));
                $instance = array_shift($receipts);
                return response()->json(['instance' => $instance, 'receipts' => $receipts], $write ? 201 : 200);
            } finally {
                fclose($file);
            }
        });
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
