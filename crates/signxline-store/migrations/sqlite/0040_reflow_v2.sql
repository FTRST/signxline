-- oldest-server: this
-- Changes no table. A server older than #116 answers 500 when a signer opens
-- an HTML document stored as version 2 (pictures, merged cells, list, radio
-- or note spots), so it must not run beside a server that writes one: every
-- server stops for this upgrade (D-0249).
SELECT 1;
