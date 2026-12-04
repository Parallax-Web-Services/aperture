<?php
// Run with the CLI inside a fresh WordPress demo container.
$origin = getenv('DEMO_ORIGIN');
$_SERVER['HTTP_HOST'] = parse_url($origin, PHP_URL_HOST) . ':' . parse_url($origin, PHP_URL_PORT);
$_SERVER['HTTPS'] = 'on';
$_SERVER['REQUEST_URI'] = '/';
$_SERVER['PHP_SELF'] = '/index.php';
define('WP_INSTALLING', true);
require '/var/www/html/wp-load.php';
require_once ABSPATH . 'wp-admin/includes/upgrade.php';

if (is_blog_installed()) {
    throw new RuntimeException('Expected an empty WordPress demo database.');
}
add_filter('pre_wp_mail', '__return_true');
wp_install('Aperture Field Notes', 'demo-owner', 'owner@example.invalid',
    false, '', bin2hex(random_bytes(32)));
$author = wp_insert_user([
    'user_login' => 'demo-editor', 'user_email' => 'editor@example.invalid',
    'user_pass' => bin2hex(random_bytes(32)), 'role' => 'author',
    'display_name' => 'Aperture Field Notes',
]);
if (is_wp_error($author)) {
    throw new RuntimeException($author->get_error_message());
}
update_option('siteurl', $origin);
update_option('home', $origin);
update_option('blogdescription', 'Field notes from the Aperture demo');
update_option('show_avatars', 0);
update_option('permalink_structure', '/%postname%/');
update_option('comment_moderation', 0);
update_option('comment_previously_approved', 0);
update_option('comments_notify', 0);
update_option('moderation_notify', 0);
$post = wp_insert_post([
    'post_title' => 'An afternoon at the observatory',
    'post_name' => 'observatory-field-notes',
    'post_content' => '<!-- wp:paragraph --><p>We opened the dome at dusk and recorded the first star. Our field notes began with Earthrise, the view of Earth from Apollo 8 in 1968. Photograph by NASA.</p><!-- /wp:paragraph -->',
    'post_author' => $author,
    'post_status' => 'publish',
    'comment_status' => 'open',
], true);
if (is_wp_error($post)) {
    throw new RuntimeException($post->get_error_message());
}
// Store real rewrite rules for the public permalink and REST endpoints.
$GLOBALS['wp_rewrite']->set_permalink_structure('/%postname%/');
$GLOBALS['wp_rewrite']->flush_rules(false);
$credential = WP_Application_Passwords::create_new_application_password($author, ['name' => 'Demo media upload']);
if (is_wp_error($credential)) {
    throw new RuntimeException($credential->get_error_message());
}
echo wp_json_encode(['password' => $credential[0], 'uuid' => $credential[1]['uuid']]);
