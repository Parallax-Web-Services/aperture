<?php
use Magento\Catalog\Api\ProductRepositoryInterface;
use Magento\Catalog\Model\Product;
use Magento\Catalog\Model\Product\Attribute\Source\Status;
use Magento\Catalog\Model\Product\Type;
use Magento\Catalog\Model\Product\Visibility;
use Magento\Catalog\Model\ProductFactory;
use Magento\CatalogInventory\Api\StockRegistryInterface;
use Magento\Cms\Api\GetPageByIdentifierInterface;
use Magento\Cms\Api\PageRepositoryInterface;
use Magento\Eav\Model\Config;
use Magento\Framework\App\Bootstrap;
use Magento\Framework\App\State;
use Magento\Store\Model\StoreManagerInterface;

require '/var/www/magento/app/bootstrap.php';
$objects = Bootstrap::create(BP, $_SERVER)->getObjectManager();
$objects->get(State::class)->setAreaCode('adminhtml');
$website = $objects->get(StoreManagerInterface::class)->getWebsite('base');
$set = $objects->get(Config::class)->getEntityType(Product::ENTITY)->getDefaultAttributeSetId();
$sku = 'APERTURE-EARTHRISE';
$product = $objects->get(ProductFactory::class)->create();
$product->setStoreId(0)->setWebsiteIds([(int) $website->getId()])
    ->setAttributeSetId($set)->setTypeId(Type::TYPE_SIMPLE)
    ->setSku($sku)->setName('Earthrise photographic print')->setUrlKey('earthrise-print')
    ->setDescription('Earth above the lunar horizon, photographed from Apollo 8 in 1968. Photograph by NASA.')
    ->setShortDescription('A photographic print from the observatory collection.')
    ->setPrice(18.50)->setWeight(0.25)->setTaxClassId(0)
    ->setVisibility(Visibility::VISIBILITY_BOTH)->setStatus(Status::STATUS_ENABLED);
$product->addImageToMediaGallery(BP . '/pub/media/import/earthrise.jpg', ['image', 'small_image', 'thumbnail'], false, false);
$objects->get(ProductRepositoryInterface::class)->save($product);
$inventory = $objects->get(StockRegistryInterface::class);
$item = $inventory->getStockItemBySku($sku);
$item->setUseConfigManageStock(false)->setManageStock(true)->setQty(25)->setIsInStock(true);
$inventory->updateStockItemBySku($sku, $item);

$home = $objects->get(GetPageByIdentifierInterface::class)->execute('home', 0);
$home->setTitle('Observatory Print Shop')->setContentHeading('Observatory Print Shop')
    ->setContent('<p><a href="{{store url=\'earthrise-print.html\'}}">Shop the Earthrise photographic print</a></p>');
$objects->get(PageRepositoryInterface::class)->save($home);
