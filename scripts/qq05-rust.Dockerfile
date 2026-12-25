# Only the two pinned, pure Python packages cross into the Rust image.
FROM python:3.12 AS validator
COPY src/modules/fiscal-documents/infrastructure/xml/xsd11/requirements.txt /tmp/
RUN pip install --no-cache-dir --no-compile --only-binary=:all: --target=/deps -r /tmp/requirements.txt

FROM qx-billing-rust:02
COPY --from=validator /deps /usr/local/lib/python3.11/dist-packages/
COPY src/modules/fiscal-documents/infrastructure/xml/xsd11/xmlschema-validator.py /opt/billing/
COPY resources/hacienda/v4.4/*.xsd resources/hacienda/v4.4/manifest.json /opt/billing/xml-schemas/v4.4/
# Preserve the official relative import "../../xmldsig-core-schema.xsd".
COPY resources/hacienda/xmldsig-core-schema.xsd /opt/billing/
RUN sed -i 's/\r$//' /opt/billing/xmldsig-core-schema.xsd && \
    python3 -I -c "import xmlschema, elementpath; assert xmlschema.__version__=='4.3.2' and elementpath.__version__=='5.1.4'" && \
    for schema in /opt/billing/xml-schemas/v4.4/*.xsd; do \
        python3 -I /opt/billing/xmlschema-validator.py compile "$schema" || exit 1; \
    done
