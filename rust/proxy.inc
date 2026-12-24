# Shared by the read pilot and the isolated transport test server.
client_max_body_size 3m;
client_body_timeout 5s;
proxy_connect_timeout 1s;
proxy_read_timeout 5s;
proxy_send_timeout 5s;
proxy_http_version 1.1;
proxy_set_header Connection "";
proxy_pass_request_headers on;
proxy_pass_request_body on;
proxy_next_upstream off;
proxy_redirect off;
proxy_cache off;
add_header Cache-Control "no-store" always;
