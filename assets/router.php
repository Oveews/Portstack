<?php
// Router for the local PHP development server. Project files stay under www.
$host = strtolower($_SERVER['HTTP_HOST'] ?? '');
$uri = rawurldecode(explode('?', $_SERVER['REQUEST_URI'], 2)[0]);
$reject = static function () { http_response_code(404); exit('Not found'); };
if (str_contains($uri, '\\') || str_contains($uri, ':') || str_contains($uri, "\0") || preg_match('~(?:^|/)\.~', $uri)) { $reject(); }
if (str_starts_with($uri, '/__portstack/')) {
    if ($uri !== '/__portstack/adminer.php' || $host !== ('127.0.0.1:' . (int) $_SERVER['SERVER_PORT']) || $_SERVER['REMOTE_ADDR'] !== '127.0.0.1') { $reject(); }
    ini_set('session.cookie_path', '/__portstack/');
    ini_set('session.use_strict_mode', '1');
    $_SERVER['PHP_SELF'] = $_SERVER['SCRIPT_NAME'] = '/__portstack/adminer.php';
    $_SERVER['SCRIPT_FILENAME'] = __DIR__ . '/adminer.php';
    require $_SERVER['SCRIPT_FILENAME'];
    return true;
}
if (!preg_match('~^([a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?)\.localhost(?::[0-9]+)?$~D', $host, $matches)) { $reject(); }
$www = realpath(dirname(__DIR__) . '/www');
if (!$www) { $reject(); }
$project = realpath($www . '/' . $matches[1]);
if (!$project || strcasecmp(dirname($project), $www) !== 0) { $reject(); }
$root = file_exists($project . '/public') ? realpath($project . '/public') : $project;
if (!$root || ($root !== $project && strcasecmp(dirname($root), $project) !== 0)) { $reject(); }
$file = realpath($root . '/' . ltrim($uri, '/'));
if ($file && is_dir($file)) {
    $file = is_file($file . '/index.php') ? realpath($file . '/index.php') : realpath($file . '/index.html');
}
if (!$file) { $file = realpath($root . '/index.php'); }
$prefix = rtrim($root, DIRECTORY_SEPARATOR) . DIRECTORY_SEPARATOR;
if (!$file || strncasecmp($file, $prefix, strlen($prefix)) !== 0 || !is_file($file)) { $reject(); }
if (strtolower(pathinfo($file, PATHINFO_EXTENSION)) === 'php') {
    $_SERVER['DOCUMENT_ROOT'] = $root;
    $_SERVER['SCRIPT_FILENAME'] = $file;
    $_SERVER['PHP_SELF'] = $_SERVER['SCRIPT_NAME'] = '/' . str_replace('\\', '/', substr($file, strlen($prefix)));
    chdir(dirname($file));
    require $file;
} else {
    $types = ['html'=>'text/html','css'=>'text/css','js'=>'text/javascript','json'=>'application/json','svg'=>'image/svg+xml','png'=>'image/png','jpg'=>'image/jpeg','ico'=>'image/x-icon','txt'=>'text/plain'];
    header('Content-Type: ' . ($types[strtolower(pathinfo($file, PATHINFO_EXTENSION))] ?? 'application/octet-stream'));
    readfile($file);
}
return true;

