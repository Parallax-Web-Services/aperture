<?php

// PHP's development router. Only a trusted local checkout runs here.
// Readiness must not run WordPress cron, follow redirects or require a Laravel /up route.
if ($_SERVER['REQUEST_URI'] === '/_aperture/ready') {
    http_response_code(204);
    return;
}

$aperturePath = rawurldecode(explode('?', $_SERVER['REQUEST_URI'], 2)[0]);
if (!str_starts_with($aperturePath, '/') || str_starts_with($aperturePath, '//')
    || str_contains($aperturePath, '\\') || str_contains($aperturePath, '/.')
    || preg_match('/[\x00-\x1f\x7f]/', $aperturePath)) {
    http_response_code(404);
    return;
}

$apertureRoot = getcwd();
$apertureFile = realpath($apertureRoot.$aperturePath);
if ($apertureFile !== false && !str_starts_with($apertureFile.'/', $apertureRoot.'/')) {
    http_response_code(404);
    return;
}
if ($apertureFile !== false && is_file($apertureFile)
    && !preg_match('/\.php[.\/]/i', $aperturePath)
    && preg_match('/\.(?:css|js|mjs|html?|png|jpe?g|gif|svg|avif|webp|ico|woff2?|ttf|otf|eot|webmanifest|mp[34]|ogg|webm|wav|pdf)$/iD', $aperturePath)
    && $apertureFile === $apertureRoot.$aperturePath) {
    return false;
}

$apertureHost = $_SERVER['HTTP_HOST'] ?? '';
$apertureSecure = getenv('APERTURE_PREVIEW_HTTPS') === 'on';
$_SERVER['SERVER_PORT'] = parse_url('http://'.$apertureHost, PHP_URL_PORT) ?: ($apertureSecure ? 443 : 80);
$_SERVER['SERVER_NAME'] = parse_url('http://'.$apertureHost, PHP_URL_HOST);
if ($apertureSecure) {
    $_SERVER['HTTPS'] = 'on';
    $_SERVER['REQUEST_SCHEME'] = 'https';
}

$apertureScript = '/index.php';
if (getenv('APERTURE_PREVIEW_KIND') === 'wordpress') {
    // Keep generated links and canonical redirects on the preview origin.
    // WordPress accepts preinitialized filters before loading the plugin API.
    $apertureUrl = ($apertureSecure ? 'https://' : 'http://').$apertureHost;
    foreach (['home', 'siteurl'] as $apertureOption) {
        $GLOBALS['wp_filter']['pre_option_'.$apertureOption][10][] = [
            'function' => static fn () => $apertureUrl,
            'accepted_args' => 0,
        ];
    }
    if ($aperturePath === '/wp-admin') {
        header('Location: /wp-admin/');
        return;
    }
    if ($aperturePath === '/wp-admin/') {
        $apertureScript = '/wp-admin/index.php';
    } elseif (preg_match('~^/(?:wp-(?:login|comments-post|signup|activate|trackback|links-opml|mail|cron)|xmlrpc|wp-admin/(?:network/|user/)?[a-z0-9-]+)\.php$~D', $aperturePath)) {
        $apertureScript = $aperturePath;
    }
}
if (($apertureScript !== '/index.php' && realpath($apertureRoot.$apertureScript) !== $apertureRoot.$apertureScript)
    || ($apertureScript === '/index.php' && $aperturePath !== '/index.php'
        && (preg_match('/\.php(?:$|[.\/])/i', $aperturePath) || ($apertureFile && is_file($apertureFile))))) {
    http_response_code(404);
    return;
}

$_SERVER['PHP_SELF'] = $_SERVER['SCRIPT_NAME'] = $apertureScript;
$_SERVER['SCRIPT_FILENAME'] = $apertureRoot.$apertureScript;
unset($_SERVER['PATH_INFO']);
require $_SERVER['SCRIPT_FILENAME'];
