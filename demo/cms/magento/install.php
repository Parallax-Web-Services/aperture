<?php
use Magento\Framework\Console\Cli;
use Symfony\Component\Console\Input\ArrayInput;

chdir('/var/www/magento');
if (file_exists('app/etc/env.php')) {
    throw new RuntimeException('Expected a fresh Magento demo instance.');
}
require 'app/bootstrap.php';
$base = getenv('DEMO_ORIGIN') . '/';
$input = new ArrayInput([
    'command' => 'setup:install',
    '--base-url' => $base, '--base-url-secure' => $base,
    '--use-secure' => '1', '--use-secure-admin' => '1', '--use-rewrites' => '1',
    '--db-host' => 'magento-db', '--db-name' => 'magento', '--db-user' => 'magento',
    '--db-password' => getenv('DEMO_SHOP_PASSWORD'),
    '--language' => 'en_US', '--currency' => 'USD', '--timezone' => 'UTC',
    '--search-engine' => 'opensearch', '--opensearch-host' => 'search',
    '--opensearch-port' => '9200', '--opensearch-enable-auth' => '0',
    '--session-save' => 'files',
]);
$input->setInteractive(false);
$application = new Cli('Magento CLI');
$application->setAutoExit(false);
exit($application->run($input));
