import crypto from 'crypto';
import path from 'path';
import type { RootField } from './types.ts';

export const fieldKey = ({ rootType, field }: RootField): string => `${rootType}.${field}`;

export const unique = <T>(values: T[]): T[] => Array.from(new Set(values));

export const isPlainObject = (value: unknown): value is Record<string, unknown> =>
  typeof value === 'object' && value !== null && !Array.isArray(value);

export const toPercent = (part: number, total: number): number =>
  total === 0 ? 0 : (part / total) * 100;

export const toRelativeFromRepo = (repoRoot: string, filePath: string): string =>
  path.relative(repoRoot, filePath).replaceAll(path.sep, '/');

export const sha256 = (value: string): string =>
  crypto.createHash('sha256').update(value, 'utf8').digest('hex');

export const toUtcCompact = (date: Date = new Date()): string => {
  const y = date.getUTCFullYear();
  const m = String(date.getUTCMonth() + 1).padStart(2, '0');
  const d = String(date.getUTCDate()).padStart(2, '0');
  const hh = String(date.getUTCHours()).padStart(2, '0');
  const mm = String(date.getUTCMinutes()).padStart(2, '0');
  const ss = String(date.getUTCSeconds()).padStart(2, '0');
  return `${y}${m}${d}${hh}${mm}${ss}`;
};
