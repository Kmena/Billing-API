-- One renewable, fenced reservation per sales document. Only LAB currently
-- acquires it. No content, credential or document status is staged here.
CREATE TABLE fiscal_preparations (
    document_id uuid PRIMARY KEY REFERENCES fiscal_documents(id) ON DELETE CASCADE,
    version bigint NOT NULL CHECK (version > 0),
    owner_id uuid,
    lease_until timestamptz,
    CHECK ((owner_id IS NULL) = (lease_until IS NULL))
);
