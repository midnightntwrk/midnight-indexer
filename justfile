set shell := ["bash", "-uc"]

# Can be overridden on the command line: `just feature=standalone`.
feature := "cloud"
packages := "indexer-common chain-indexer wallet-indexer indexer-api spo-indexer indexer-standalone indexer-tests"
rust_version := `grep channel rust-toolchain.toml | sed -r 's/channel = "(.*)"/\1/'`
latest_node_version := `tail -n 1 NODE_VERSIONS`
node_image := "ghcr.io/midnightntwrk/midnight-node"
cargo_auditable_version := `grep -E '^\s+CARGO_AUDITABLE_VERSION:' .github/workflows/build-indexer-images.yaml | sed -E 's/#.*//; s/^[^:]*:[[:space:]]*//; s/[[:space:]]+$//' | tr -d \"\'`
cargo_chef_version := `grep -E '^\s+CARGO_CHEF_VERSION:' .github/workflows/build-indexer-images.yaml | sed -E 's/#.*//; s/^[^:]*:[[:space:]]*//; s/[[:space:]]+$//' | tr -d \"\'`

check:
    for package in {{packages}}; do \
        cargo check -p "$package" --tests --features {{feature}}; \
    done

license-headers:
    ./license_headers.sh

fmt:
    cargo fmt

fmt-check:
    cargo fmt --check

fix:
    cargo fix --allow-dirty --allow-staged --features {{feature}} --tests

lint:
    for package in {{packages}}; do \
        cargo clippy -p "$package" --no-deps --tests --features {{feature}} -- -D warnings; \
    done

lint-fix:
    for package in {{packages}}; do \
        cargo clippy -p "$package" --no-deps --tests --fix --allow-dirty --allow-staged --features {{feature}}; \
    done

test:
    # We must build the executables needed by the e2e tests!
    # Selecting the whole workspace with tests resolves the same dependency features as nextest, so nextest and the schema check reuse these artifacts.
    # Naming the binaries keeps this build from overwriting the other feature's executables in target/debug. Cargo still rebuilds chain-indexer because its integration tests need its binary.
    cargo build --workspace --tests --features {{feature}} --bin indexer-api-cli \
        {{ if feature == "cloud" { "--bin chain-indexer --bin wallet-indexer --bin indexer-api" } else { "--bin indexer-standalone" } }}
    cargo nextest run --workspace --exclude indexer-standalone --features {{feature}}
    # Check indexer-api schema:
    "${CARGO_TARGET_DIR:-target}/debug/indexer-api-cli" print-api-schema-v4 > \
        indexer-api/graphql/schema-v4.graphql.check
    @if ! cmp -s indexer-api/graphql/schema-v4.graphql indexer-api/graphql/schema-v4.graphql.check; then \
        echo "schema-v4.graphql has changes!"; exit 1; \
    fi

# `doc_cfg` (feature badges) is unstable; RUSTC_BOOTSTRAP=1 lets the pinned stable toolchain accept it.
doc:
    RUSTC_BOOTSTRAP=1 RUSTDOCFLAGS="-D warnings --cfg docsrs" cargo doc -p indexer-common --no-deps --features {{feature}}
    RUSTC_BOOTSTRAP=1 RUSTDOCFLAGS="-D warnings --cfg docsrs" cargo doc -p chain-indexer  --no-deps --features {{feature}}
    RUSTC_BOOTSTRAP=1 RUSTDOCFLAGS="-D warnings --cfg docsrs" cargo doc -p wallet-indexer --no-deps --features {{feature}}
    RUSTC_BOOTSTRAP=1 RUSTDOCFLAGS="-D warnings --cfg docsrs" cargo doc -p indexer-api    --no-deps --features {{feature}}
    if [ "{{feature}}" = "standalone" ]; then \
        RUSTC_BOOTSTRAP=1 RUSTDOCFLAGS="-D warnings --cfg docsrs" cargo doc -p indexer-standalone --no-deps --features standalone; \
    fi

bench:
    cargo bench -p indexer-common -p chain-indexer --features standalone

all: license-headers check fmt lint test doc

all-all:
    just feature=cloud all
    just feature=standalone all

coverage:
    ./coverage.sh

# Measure block sourcing from a node, release build: `just source-throughput ws://… [from] [count]`,
# by default from genesis to the finalized height. Further settings from env vars, see
# `chain-indexer/tests/pipelines/source_throughput.rs`. The pipelines don't depend on the feature;
# standalone is the one that builds without services.
source-throughput url from="0" count="":
    @NODE_URL='{{url}}' SOURCE_FROM={{from}} SOURCE_COUNT={{count}} \
        cargo nextest run -p chain-indexer --features standalone --release --run-ignored only \
        -E 'binary(pipelines) & test(source_throughput::)' --no-capture

# Record decode fixtures from a node: `just source-record-fixtures ws://… preprod genesis=0,block=1`.
source-record-fixtures url name heights:
    @NODE_URL='{{url}}' FIXTURE_NAME={{name}} FIXTURE_HEIGHTS={{heights}} \
        cargo nextest run -p chain-indexer --features standalone --run-ignored only \
        -E 'test(=pipeline::decode::tests::record_decode_fixtures)' --no-capture

generate-indexer-api-schema:
    cargo run -p indexer-api --features {{feature}} --bin indexer-api-cli print-api-schema-v4 > \
        indexer-api/graphql/schema-v4.graphql

generate-spo-api-schema:
    cargo run -p spo-api --features cloud --bin spo-api-cli print-api-schema-v1 > \
        spo-api/graphql/schema-v1.graphql

build-docker-image package profile="dev":
    tag=$(git rev-parse --short=8 HEAD) && \
    docker build \
        --build-arg "RUST_VERSION={{rust_version}}" \
        --build-arg "PROFILE={{profile}}" \
        --build-arg "CARGO_AUDITABLE_VERSION={{cargo_auditable_version}}" \
        --build-arg "CARGO_CHEF_VERSION={{cargo_chef_version}}" \
        --build-arg "MIDNIGHT_INDEXER_GIT_SHA=${tag}" \
        -t midnightntwrk/{{package}}:${tag} \
        -t midnightntwrk/{{package}}:latest \
        -f {{package}}/Dockerfile \
        .

run-chain-indexer node="ws://localhost:9944" network_id="undeployed":
    docker compose up -d --wait postgres nats
    RUST_LOG=chain_indexer=debug,indexer_common=debug,fastrace_opentelemetry=off,tracing::span=off,midnight_ledger=warn,midnight_zswap=warn,info \
        CONFIG_FILE=chain-indexer/config.yaml \
        APP__APPLICATION__NETWORK_ID={{network_id}} \
        APP__INFRA__NODE__URL={{node}} \
        cargo run -p chain-indexer --features {{feature}}

run-wallet-indexer network_id="undeployed":
    docker compose up -d --wait postgres nats
    RUST_LOG=wallet_indexer=debug,indexer_common=debug,fastrace_opentelemetry=off,info \
        CONFIG_FILE=wallet-indexer/config.yaml \
        APP__APPLICATION__NETWORK_ID={{network_id}} \
        cargo run -p wallet-indexer --features {{feature}}

run-indexer-api network_id="undeployed":
    docker compose up -d --wait postgres nats
    RUST_LOG=indexer_api=debug,indexer_common=debug,info \
        CONFIG_FILE=indexer-api/config.yaml \
        APP__APPLICATION__NETWORK_ID={{network_id}} \
        cargo run -p indexer-api --bin indexer-api --features {{feature}}

run-spo-indexer node="ws://localhost:9944" network_id="undeployed":
    docker compose up -d --wait postgres
    RUST_LOG=spo_indexer=debug,indexer_common=debug,fastrace_opentelemetry=off,info \
        CONFIG_FILE=spo-indexer/config.yaml \
        APP__APPLICATION__NETWORK_ID={{network_id}} \
        APP__INFRA__NODE__URL={{node}} \
        cargo run -p spo-indexer --features {{feature}}

run-indexer-standalone node="ws://localhost:9944" network_id="undeployed":
    mkdir -p target/data
    RUST_LOG=indexer=debug,chain_indexer=debug,wallet_indexer=debug,indexer_api=debug,indexer_common=debug,fastrace_opentelemetry=off,info \
        CONFIG_FILE=indexer-standalone/config.yaml \
        APP__APPLICATION__NETWORK_ID={{network_id}} \
        APP__INFRA__NODE__URL={{node}} \
        APP__INFRA__STORAGE__CNN_URL=target/data/indexer.sqlite \
        APP__INFRA__LEDGER_DB__CNN_URL=target/data/ledger-db.sqlite \
        cargo run -p indexer-standalone --features standalone

# generate-node-data wipes `.node/<node_version>`, so it has to run before
# get-node-metadata writes metadata.scale there.
update-node node_version=latest_node_version toolkit_version=node_version: (generate-node-data node_version toolkit_version) (get-node-metadata node_version)

generate-node-data node_version=latest_node_version toolkit_version=node_version:
    ./generate_node_data.sh {{node_version}} {{toolkit_version}}

get-node-metadata node_version=latest_node_version:
    ./get_node_metadata.sh {{node_version}}

generate-txs node_version=latest_node_version toolkit_version=node_version:
    ./generate_txs.sh {{node_version}} {{toolkit_version}}

run-node node_version=latest_node_version:
    #!/usr/bin/env bash
    node_dir=$(mktemp -d)
    cp -r ./.node/{{node_version}}/ $node_dir
    # SIDECHAIN_BLOCK_BENEFICIARY specifies the wallet that receives block rewards and transaction fees (DUST).
    # This hex value is a public key that matches the one used in toolkit-e2e.sh.
    docker run \
        --name node \
        -p 9944:9944 \
        -e SHOW_CONFIG=false \
        -e CFG_PRESET=dev \
        -e SIDECHAIN_BLOCK_BENEFICIARY="04bcf7ad3be7a5c790460be82a713af570f22e0f801f6659ab8e84a52be6969e" \
        -v $node_dir:/node \
        {{node_image}}:{{node_version}}
