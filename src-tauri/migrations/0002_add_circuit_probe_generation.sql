-- 代次隔离旧请求结果；每个工具/Provider 只持有一个半开探测标识。
ALTER TABLE provider_health ADD COLUMN circuit_epoch INTEGER NOT NULL DEFAULT 0 CHECK (circuit_epoch >= 0);
ALTER TABLE provider_health ADD COLUMN probe_token TEXT CHECK (probe_token IS NULL OR state = 'half_open');
-- 旧版原型曾允许多个探测；按已明确的单探测合同收敛并使旧草稿失效。
UPDATE routing_configs SET half_open_max_probes = 1, revision = revision + 1 WHERE half_open_max_probes <> 1;
