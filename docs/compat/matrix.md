# Compatibility Matrix

What signxline implements of the DocuSign eSignature REST API v2.1, and
where it knowingly differs. Decisions about undocumented behaviour are in
[decisions.md](decisions.md).

| Surface | Status | Notes |
|---------|--------|-------|
| Storage drivers: SQLite, PostgreSQL 15+ | Implemented | Plan 1.1. One shared test suite runs on both. Not an API surface: the storage behind every API. |
