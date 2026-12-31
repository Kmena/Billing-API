# QA por defecto. Compose selecciona lab con el simulador fijado al compilar.
FROM python:3.12 AS validator
RUN pip install --no-cache-dir --no-compile --only-binary=:all: --target=/deps \
        xmlschema==4.3.2 elementpath==5.1.4

FROM rust:1-bookworm@sha256:ee8a3230f0354f37138a93947f3e75893448215e160623e125340aa2da114b1d AS toolchain
RUN sed -i 's|http://deb.debian.org|https://deb.debian.org|g' /etc/apt/sources.list.d/debian.sources \
    && apt-get update && apt-get install -y --no-install-recommends \
        libcurl4-openssl-dev python3 python3-xmlsec python3-cryptography python3-lxml openjdk-17-jdk-headless \
    && rm -rf /var/lib/apt/lists/*
COPY --from=validator /deps /usr/local/lib/python3.11/dist-packages/
COPY rust/bootstrap/ /opt/billing/
COPY rust/signing/ /opt/billing/
RUN /usr/bin/python3 -I -c "import xmlsec, cryptography, lxml, xmlschema, elementpath; assert xmlschema.__version__=='4.3.2' and elementpath.__version__=='5.1.4'" \
    && javac -Xlint:all -Werror /opt/billing/Verify.java \
    && for schema in /opt/billing/xml-schemas/v4.4/*.xsd; do \
        /usr/bin/python3 -I /opt/billing/xmlschema-validator.py compile "$schema" || exit 1; \
    done
WORKDIR /src

FROM toolchain AS source
COPY rust/ ./
RUN cargo fetch --locked --target "$(rustc -vV | sed -n 's/^host: //p')"

FROM source AS lab-build
ARG LAB_PROFILE=release
RUN case "$LAB_PROFILE" in \
        release) artifacts=release ;; \
        dev) artifacts=debug ;; \
        *) echo "LAB_PROFILE must be release or dev" >&2; exit 1 ;; \
    esac \
    && CARGO_PROFILE_DEV_DEBUG=0 cargo build --profile "$LAB_PROFILE" --offline --locked --features lab \
        --bins --example vt04_seed --example lab_m2m \
    && mkdir -p /out \
    && cp "target/$artifacts/billing" \
        "target/$artifacts/examples/vt04_seed" "target/$artifacts/examples/lab_m2m" /out/ \
    && ln -s billing /out/billing-read \
    && ln -s billing /out/billing-worker

FROM toolchain AS lab
ARG LAB_PROFILE=release
LABEL io.qubix.billing.lab-profile="$LAB_PROFILE"
COPY --from=lab-build /out/ /usr/local/bin/
USER 10001:10001
CMD ["billing"]

# Explicit BA-01 candidate. Requires an already provisioned synthetic clone.
# No enrollment helpers, client keys or service data are copied into this image.
FROM source AS lab-multi-build
RUN cargo build --release --offline --locked --features lab-multi --bin billing \
    && mkdir -p /out \
    && cp target/release/billing /out/ \
    && ln -s billing /out/billing-read \
    && ln -s billing /out/billing-worker

FROM toolchain AS lab-multi
LABEL io.qubix.billing.lab-profile="release" io.qubix.billing.lab-features="lab-multi"
COPY --from=lab-multi-build /out/ /usr/local/bin/
COPY rust/migrations/ /src/migrations/
COPY qa/ba01-lab/migrations/0708_association_grants.sql /src/migrations/
RUN echo "d80fd5946c75630a90e2888f7761e20bdad093ece3c44d6d753a86790c7105498fd19b070606d49feab35e8fd30444ee  /src/migrations/0708_association_grants.sql" | sha384sum -c -
USER 10001:10001
CMD ["billing"]

FROM source AS qa
RUN /usr/bin/python3 -IB tests/cl03_xsd.py
RUN cargo test --offline --locked --lib --no-run \
    && cargo test --offline --locked --lib --features lab --no-run
CMD ["cargo", "test", "--offline", "--locked", "--lib"]
