dev: gen
    cargo watch -x run

demo: gen
    SCHEDJ_PROVIDER=demo cargo run -p schedj

install-esquema:
    cargo install esquema-cli --locked --git https://github.com/fatfingers23/esquema.git --rev 9ef00b9d631b746bd6396fb46ba255eb9360e43f

gen:
    find ./crates/lexicons/src -type f ! -name .gitkeep -delete
    esquema-cli generate local --lexdir ./lexicons/ --outdir ./crates/lexicons/src
    cargo fmt --package lexicons
