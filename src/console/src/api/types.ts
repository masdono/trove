// API Types for Redis-Svelte Management Console

export interface ClusterStatus {
  clusterId: string;
  observedAt: string;
  ageMs: number;
  stale: boolean;
  status: 'healthy' | 'degraded' | 'critical' | 'unknown';
  leaderId: string;
  term: number;
  voters: {
    configured: number;
    reachable: number;
    required: number;
  };
  replicas: {
    desired: number;
    ready: number;
  };
  revisionDrift: string | null;
  writeAvailable: boolean;
  controlDb: 'available' | 'unavailable' | 'degraded';
  openIncidents: {
    critical: number;
    warning: number;
  };
  reasons: string[];
}

export interface NodeStatus {
  id: string;
  clusterId: string;
  endpoints: {
    data: string;
    management: string;
    probe: string;
  };
  role: 'leader' | 'follower' | 'learner' | 'unknown';
  term: number;
  health: 'healthy' | 'degraded' | 'critical' | 'unknown';
  lastHeartbeat: string;
  lastHeartbeatAgeMs: number;
  appliedIndex: number;
  durableIndex: number;
  receivedIndex: number;
  replicationLagMs: number;
  memory: {
    used: number;
    total: number;
    fragmentation: number;
  };
  disk: {
    used: number;
    total: number;
  };
  clients: number;
  blockedReason: string | null;
  zone: string;
  buildVersion: string;
  uptime: number;
}

export interface ClusterConfig {
  cluster: {
    name: string;
    autoJoin: boolean;
    voterPolicy: {
      target: number;
      minimum: number;
      maximum: number;
    };
    placement: {
      failureDomains: string[];
      onePerDomain: boolean;
    };
  };
  database: {
    provider: 'postgresql' | 'mariadb' | 'mongodb';
    connectionString: string;
  };
  node: {
    dataDirectory: string;
    identityFile: string;
    bindAddresses: string[];
    advertisedAddress: string | null;
  };
  security: {
    tls: {
      enabled: boolean;
      certFile: string;
      keyFile: string;
      caFile: string;
    };
    auth: {
      enabled: boolean;
      defaultUser: string;
    };
  };
  limits: {
    maxMemory: number;
    maxClients: number;
    maxDatabases: number;
  };
  eviction: {
    policy: string;
    samples: number;
  };
  persistence: {
    journal: {
      segmentSize: number;
      syncPolicy: 'never' | 'always' | 'periodic';
      maxSegments: number;
    };
    snapshot: {
      enabled: boolean;
      interval: number;
      retention: number;
    };
  };
  monitoring: {
    metricsRetention: {
      highRes: number;
      mediumRes: number;
      lowRes: number;
    };
    alerting: {
      enabled: boolean;
      smtp: {
        host: string;
        port: number;
        username: string;
        from: string;
      } | null;
      webhooks: string[];
    };
  };
}

export interface User {
  id: string;
  email: string;
  name: string;
  roles: string[];
  clusters: string[];
  mfaEnabled: boolean;
  status: 'active' | 'locked' | 'disabled' | 'archived';
  createdAt: string;
  lastLogin: string | null;
  avatarUrl: string | null;
}

export interface Session {
  id: string;
  userId: string;
  ip: string;
  userAgent: string;
  createdAt: string;
  lastActivity: string;
  expiresAt: string;
  current: boolean;
}

export interface Operation {
  id: string;
  clusterId: string;
  type: string;
  status: 'queued' | 'validating' | 'running' | 'succeeded' | 'failed' | 'cancelled';
  actor: string;
  createdAt: string;
  startedAt: string | null;
  completedAt: string | null;
  progress: number;
  steps: OperationStep[];
  result: any;
  error: string | null;
  idempotencyKey: string;
}

export interface OperationStep {
  name: string;
  status: 'pending' | 'running' | 'succeeded' | 'failed' | 'skipped';
  startedAt: string | null;
  completedAt: string | null;
  message: string | null;
}

export interface AlertRule {
  id: string;
  clusterId: string;
  name: string;
  metric: string;
  condition: 'above' | 'below' | 'equal' | 'not_equal';
  warningThreshold: number;
  criticalThreshold: number;
  duration: number;
  severity: 'warning' | 'critical';
  enabled: boolean;
  channels: string[];
  runbookUrl: string | null;
  createdAt: string;
  updatedAt: string;
}

export interface Alert {
  id: string;
  ruleId: string;
  clusterId: string;
  resource: string;
  severity: 'warning' | 'critical';
  status: 'pending' | 'firing' | 'recovering' | 'resolved';
  value: number;
  threshold: number;
  message: string;
  startedAt: string;
  acknowledgedAt: string | null;
  acknowledgedBy: string | null;
  resolvedAt: string | null;
}

export interface MetricQuery {
  metric: string;
  clusterId?: string;
  nodeId?: string;
  start: string;
  end: string;
  step: number;
  aggregation: 'avg' | 'sum' | 'min' | 'max' | 'count';
}

export interface MetricResult {
  metric: string;
  labels: Record<string, string>;
  values: [number, number][]; // [timestamp, value]
}

export interface KeyInfo {
  key: string;
  type: 'string' | 'list' | 'set' | 'zset' | 'hash' | 'stream';
  ttl: number; // -1 = no expiry, -2 = doesn't exist
  size: number;
  encoding: string;
  idleTime: number;
  accessCount: number;
  preview: string;
}

export interface KeyScanResult {
  cursor: number;
  keys: KeyInfo[];
  complete: boolean;
}

export interface BackupInfo {
  id: string;
  clusterId: string;
  status: 'pending' | 'running' | 'completed' | 'failed';
  type: 'full' | 'incremental';
  size: number;
  startedAt: string;
  completedAt: string | null;
  error: string | null;
  manifest: BackupManifest | null;
}

export interface BackupManifest {
  version: string;
  term: number;
  index: number;
  timestamp: string;
  databases: number;
  totalKeys: number;
  checksum: string;
}

export interface ApiError {
  type: string;
  title: string;
  status: number;
  code: string;
  detail: string;
  fieldErrors?: Record<string, string[]>;
  requestId: string;
}

export interface PaginatedResponse<T> {
  data: T[];
  cursor: string | null;
  nextCursor: string | null;
  hasMore: boolean;
  total: number;
}

// Request/Response types
export interface CreateClusterRequest {
  name: string;
  initialVoters: string[];
  config: Partial<ClusterConfig>;
}

export interface UpdateConfigRequest {
  config: Partial<ClusterConfig>;
  expectedRevision: string;
}

export interface CreateOperationRequest {
  type: string;
  target: string;
  params: Record<string, any>;
  idempotencyKey: string;
}

export interface AdmitNodeRequest {
  nodeId: string;
  approve: boolean;
}

export interface PromoteVoterRequest {
  nodeId: string;
}

export interface DrainNodeRequest {
  nodeId: string;
  timeout: number;
}

export interface RemoveNodeRequest {
  nodeId: string;
  force: boolean;
}