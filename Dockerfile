# Imagen de compilación y QA. No inicia servicios ni incluye secretos.
FROM python:3.12 AS validator
RUN pip install --no-cache-dir --no-compile --only-binary=:all: --target=/deps \
        xmlschema==4.3.2 elementpath==5.1.4

FROM rust:1-bookworm@sha256:ee8a3230f0354f37138a93947f3e75893448215e160623e125340aa2da114b1d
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
COPY rust/ ./
RUN /usr/bin/python3 -IB tests/cl03_xsd.py
RUN cargo fetch --locked --target "$(rustc -vV | sed -n 's/^host: //p')" \
    && cargo test --offline --locked --lib --no-run \
    && cargo test --offline --locked --lib --features lab --no-run
CMD ["cargo", "test", "--offline", "--locked", "--lib"]
