<?php
use Magento\Framework\App\Bootstrap;
use Magento\Framework\App\ResourceConnection;

// A successful probe requires the catalog row in this site's database.
try {
    require dirname(__DIR__) . '/app/bootstrap.php';
    $resources = Bootstrap::create(BP, $_SERVER)->getObjectManager()->get(ResourceConnection::class);
    $db = $resources->getConnection();
    $select = $db->select()->from($resources->getTableName('catalog_product_entity'), 'entity_id')
        ->where('sku = ?', 'APERTURE-EARTHRISE');
    http_response_code($db->fetchOne($select) ? 204 : 503);
} catch (Throwable $error) {
    http_response_code(503);
}
