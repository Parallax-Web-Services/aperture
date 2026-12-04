FROM composer:2.10@sha256:2cf275428757e5435a667bfc0d038b14520ca02be2b1b70d44a05c8c19e2de48 AS composer
FROM php:8.5.13-apache-bookworm@sha256:d957bad3ee176f590dd7585c24cbd995e1635d203225d82d0cace11422793e34

RUN apt-get update && apt-get install -y --no-install-recommends \
        libfreetype6-dev libjpeg62-turbo-dev libpng-dev libicu-dev \
        libxml2-dev libxslt1-dev libzip-dev unzip \
    && docker-php-ext-configure gd --with-freetype --with-jpeg \
    && docker-php-ext-install -j4 bcmath ftp gd intl pdo_mysql soap sockets xsl zip \
    && rm -rf /var/lib/apt/lists/*
COPY --from=composer /usr/bin/composer /usr/local/bin/composer
WORKDIR /var/www/magento
RUN curl -fsSL --retry 2 --max-time 180 \
        https://codeload.github.com/magento/magento2/tar.gz/755e34dd689021c5165db9d35ecff74f7dc51527 -o /tmp/core.tgz \
    && echo "a92f62dac74926e089dd0f1402f7a0e77d99a495828f80c6fd7c13dd0a448a89  /tmp/core.tgz" | sha256sum -c - \
    && tar -xzf /tmp/core.tgz --strip-components=1 && rm /tmp/core.tgz \
    && COMPOSER_ALLOW_SUPERUSER=1 composer install --no-dev --prefer-dist --no-interaction --no-progress \
    && composer clear-cache \
    && mkdir -p generated var pub/static pub/media \
    && chown -R www-data:www-data app/etc generated var pub/static pub/media
RUN a2enmod rewrite headers expires \
    && printf 'memory_limit=1G\ndate.timezone=UTC\n' > /usr/local/etc/php/conf.d/aperture-demo.ini
COPY site.conf /etc/apache2/sites-available/000-default.conf
COPY ready.php pub/aperture-ready.php
COPY --chown=www-data:www-data earthrise.jpg pub/media/import/earthrise.jpg
