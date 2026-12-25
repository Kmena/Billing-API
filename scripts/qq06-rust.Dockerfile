FROM qx-billing-rust:05
RUN sed -i 's|http://deb.debian.org|https://deb.debian.org|g' /etc/apt/sources.list.d/debian.sources && \
    apt-get update && apt-get install -y --no-install-recommends \
        python3-xmlsec python3-cryptography openjdk-17-jdk-headless && \
    rm -rf /var/lib/apt/lists/* && python3 -I -c "import xmlsec, cryptography"
COPY resources/hacienda/v4.4/signature-policy-v4.4.pdf /opt/billing/
RUN echo '0d6c629f5c5639e23c3ae5905dace1e158cb5806822c003de787a6ec3321d21f  /opt/billing/signature-policy-v4.4.pdf' | sha256sum -c -
COPY rust/signing/ /opt/billing/
RUN javac -Xlint:all -Werror /opt/billing/Verify.java
