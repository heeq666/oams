-- 产物文件：版本号与更多可预览的格式。
-- 幂等，可重复执行：旧库没有迁移记录时会整体重跑一遍。
ALTER TABLE oams.entry_files
    ADD COLUMN IF NOT EXISTS version_no integer NOT NULL DEFAULT 1,
    ADD COLUMN IF NOT EXISTS supersedes uuid;

ALTER TABLE oams.entry_files
    DROP CONSTRAINT IF EXISTS entry_files_content_type_check;

DO $$
BEGIN
    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint
         WHERE conrelid = 'oams.entry_files'::regclass
           AND conname = 'entry_files_content_type_check'
    ) THEN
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
    END IF;
END
$$;

CREATE INDEX IF NOT EXISTS entry_files_version_idx
    ON oams.entry_files (entry_id, filename, version_no DESC);
