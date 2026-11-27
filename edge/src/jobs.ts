import type { JobRow } from "./types";

const JOB_COLUMNS = [
  "job_id",
  "status",
  "version",
  "idempotency_key",
  "privacy_mode",
  "demo",
  "artifact_uri",
  "model",
  "provider",
  "result_uri",
  "created_at",
  "updated_at",
] as const;

export async function insertJob(db: D1Database, job: JobRow): Promise<void> {
  const placeholders = JOB_COLUMNS.map(() => "?").join(", ");
  await db
    .prepare(`INSERT INTO jobs (${JOB_COLUMNS.join(", ")}) VALUES (${placeholders})`)
    .bind(...JOB_COLUMNS.map((column) => job[column]))
    .run();
}

export async function transition(
  db: D1Database,
  jobId: string,
  expectedVersion: number,
  status: string,
  updatedAt = new Date().toISOString(),
): Promise<boolean> {
  const result = await db
    .prepare(
      "UPDATE jobs SET status = ?, version = version + 1, updated_at = ? WHERE job_id = ? AND version = ?",
    )
    .bind(status, updatedAt, jobId, expectedVersion)
    .run();
  return result.meta.changes === 1;
}

export async function getJob(db: D1Database, jobId: string): Promise<JobRow | null> {
  return db
    .prepare(`SELECT ${JOB_COLUMNS.join(", ")} FROM jobs WHERE job_id = ?`)
    .bind(jobId)
    .first<JobRow>();
}
