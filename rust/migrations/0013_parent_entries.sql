-- 父子记录：一条记录可以挂在另一条下面。
ALTER TABLE oams.interface_entries
    ADD COLUMN IF NOT EXISTS parent_entry_id uuid REFERENCES oams.interface_entries (entry_id) ON DELETE SET NULL;

CREATE INDEX IF NOT EXISTS interface_entries_parent_idx ON oams.interface_entries (parent_entry_id)
    WHERE parent_entry_id IS NOT NULL;
