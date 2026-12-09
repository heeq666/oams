-- 产物文件：版本号与更多可预览的格式。
ALTER TABLE oams.entry_files
    ADD COLUMN version_no integer NOT NULL DEFAULT 1,
    ADD COLUMN supersedes uuid;

ALTER TABLE oams.entry_files
    DROP CONSTRAINT entry_files_content_type_check;

ALTER TABLE oams.entry_files
    ADD CONSTRAINT entry_files_content_type_check CHECK (content_type = ANY (ARRAY[
        'image/png'::text,
        'image/jpeg'::text,
        'image/webp'::text,
        'application/pdf'::text,
        'text/plain'::text,
        'text/csv'::text,
        'text/markdown'::text,
        'application/json'::text,
        'application/vnd.openxmlformats-officedocument.wordprocessingml.document'::text,
        'application/vnd.openxmlformats-officedocument.spreadsheetml.sheet'::text,
        'application/zip'::text
    ]));

CREATE INDEX entry_files_version_idx ON oams.entry_files (entry_id, filename, version_no DESC);
