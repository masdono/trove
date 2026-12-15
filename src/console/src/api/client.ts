// API Client for Redis-Svelte Management Console

import { authStore } from '$stores/auth';
import type { ApiError } from './types';

const API_BASE = '/api/v1';

class ApiClient {
  private async request<T>(
    endpoint: string,
    options: RequestInit = {}
  ): Promise<T> {
    const token = localStorage.getItem('auth_token');
    
    const headers: HeadersInit = {
      'Content-Type': 'application/json',
      ...options.headers,
    };

    if (token) {
      (headers as Record<string, string>)['Authorization'] = `Bearer ${token}`;
    }

    const response = await fetch(`${API_BASE}${endpoint}`, {
      ...options,
      headers,
    });

    if (!response.ok) {
      let error: ApiError;
      try {
        error = await response.json();
      } catch {
        error = {
          type: 'error',
          title: 'Request failed',
          status: response.status,
          code: 'UNKNOWN_ERROR',
          detail: response.statusText,
          requestId: '',
        };
      }
      throw new ApiError(error);
    }

    if (response.status === 204) {
      return undefined as T;
    }

    return response.json();
  }

  // Cluster
  async getClusterStatus(): Promise<ClusterStatus> {
    return this.request('/cluster/status');
  }

  async getClusterNodes(): Promise<NodeStatus[]> {
    return this.request('/nodes');
  }

  async getNodeStatus(nodeId: string): Promise<NodeStatus> {
    return this.request(`/nodes/${nodeId}/status`);
  }

  // Configuration
  async getConfig(): Promise<ClusterConfig> {
    return this.request('/config');
  }

  async validateConfig(config: Partial<ClusterConfig>): Promise<{ valid: boolean; errors: string[] }> {
    return this.request('/config/validate', {
      method: 'POST',
      body: JSON.stringify(config),
    });
  }

  async updateConfig(config: Partial<ClusterConfig>, expectedRevision: string): Promise<ClusterConfig> {
    return this.request('/config', {
      method: 'PUT',
      headers: { 'If-Match': expectedRevision },
      body: JSON.stringify(config),
    });
  }

  // Nodes
  async admitNode(nodeId: string, approve: boolean): Promise<void> {
    return this.request(`/nodes/${nodeId}/admit`, {
      method: 'POST',
      body: JSON.stringify({ approve }),
    });
  }

  async promoteVoter(nodeId: string): Promise<void> {
    return this.request(`/nodes/${nodeId}/promote-voter`, {
      method: 'POST',
    });
  }

  async drainNode(nodeId: string, timeout: number = 60): Promise<void> {
    return this.request(`/nodes/${nodeId}/drain`, {
      method: 'POST',
      body: JSON.stringify({ timeout }),
    });
  }

  async removeNode(nodeId: string, force: boolean = false): Promise<void> {
    return this.request(`/nodes/${nodeId}/remove`, {
      method: 'POST',
      body: JSON.stringify({ force }),
    });
  }

  // Operations
  async getOperations(filters?: { status?: string; type?: string; limit?: number }): Promise<Operation[]> {
    const params = new URLSearchParams();
    if (filters?.status) params.set('status', filters.status);
    if (filters?.type) params.set('type', filters.type);
    if (filters?.limit) params.set('limit', filters.limit.toString());
    
    return this.request(`/operations?${params.toString()}`);
  }

  async getOperation(operationId: string): Promise<Operation> {
    return this.request(`/operations/${operationId}`);
  }

  async createOperation(operation: CreateOperationRequest): Promise<Operation> {
    return this.request('/operations', {
      method: 'POST',
      body: JSON.stringify(operation),
    });
  }

  // Keys
  async scanKeys(cursor: number = 0, pattern?: string, count: number = 100): Promise<KeyScanResult> {
    const params = new URLSearchParams();
    params.set('cursor', cursor.toString());
    if (pattern) params.set('pattern', pattern);
    params.set('count', count.toString());
    
    return this.request(`/keys?${params.toString()}`);
  }

  async inspectKey(key: string): Promise<KeyInfo> {
    return this.request('/keys/inspect', {
      method: 'POST',
      body: JSON.stringify({ key }),
    });
  }

  async deleteKey(key: string): Promise<void> {
    return this.request('/keys', {
      method: 'DELETE',
      body: JSON.stringify({ keys: [key] }),
    });
  }

  // Monitoring
  async getMetrics(query: MetricQuery): Promise<MetricResult[]> {
    return this.request('/metrics/query', {
      method: 'POST',
      body: JSON.stringify(query),
    });
  }

  async getAlertRules(): Promise<AlertRule[]> {
    return this.request('/alert-rules');
  }

  async createAlertRule(rule: Omit<AlertRule, 'id' | 'createdAt' | 'updatedAt'>): Promise<AlertRule> {
    return this.request('/alert-rules', {
      method: 'POST',
      body: JSON.stringify(rule),
    });
  }

  async updateAlertRule(ruleId: string, rule: Partial<AlertRule>): Promise<AlertRule> {
    return this.request(`/alert-rules/${ruleId}`, {
      method: 'PATCH',
      body: JSON.stringify(rule),
    });
  }

  async deleteAlertRule(ruleId: string): Promise<void> {
    return this.request(`/alert-rules/${ruleId}`, {
      method: 'DELETE',
    });
  }

  async getAlerts(filters?: { severity?: string; status?: string; resource?: string }): Promise<Alert[]> {
    const params = new URLSearchParams();
    if (filters?.severity) params.set('severity', filters.severity);
    if (filters?.status) params.set('status', filters.status);
    if (filters?.resource) params.set('resource', filters.resource);
    
    return this.request(`/alerts?${params.toString()}`);
  }

  async acknowledgeAlert(alertId: string): Promise<void> {
    return this.request(`/alerts/${alertId}/acknowledge`, {
      method: 'POST',
    });
  }

  async closeAlert(alertId: string): Promise<void> {
    return this.request(`/alerts/${alertId}/close`, {
      method: 'POST',
    });
  }

  // Backups
  async getBackups(): Promise<BackupInfo[]> {
    return this.request('/backups');
  }

  async createBackup(type: 'full' | 'incremental' = 'full'): Promise<BackupInfo> {
    return this.request('/backups', {
      method: 'POST',
      body: JSON.stringify({ type }),
    });
  }

  async getBackup(backupId: string): Promise<BackupInfo> {
    return this.request(`/backups/${backupId}`);
  }

  async deleteBackup(backupId: string): Promise<void> {
    return this.request(`/backups/${backupId}`, {
      method: 'DELETE',
    });
  }

  // Auth
  async login(email: string, password: string, mfaCode?: string): Promise<{ user: User; access_token: string }> {
    return this.request('/auth/login', {
      method: 'POST',
      body: JSON.stringify({ email, password, mfa_code: mfaCode }),
    });
  }

  async logout(): Promise<void> {
    return this.request('/auth/logout', { method: 'POST' });
  }

  async getCurrentUser(): Promise<User> {
    return this.request('/auth/me');
  }

  async getSessions(): Promise<Session[]> {
    return this.request('/auth/me/sessions');
  }

  async revokeSession(sessionId: string): Promise<void> {
    return this.request(`/auth/me/sessions/${sessionId}`, { method: 'DELETE' });
  }

  async revokeAllSessions(): Promise<void> {
    return this.request('/auth/logout-all', { method: 'POST' });
  }

  // Users (Admin)
  async getUsers(): Promise<User[]> {
    return this.request('/users');
  }

  async getUser(userId: string): Promise<User> {
    return this.request(`/users/${userId}`);
  }

  async createUser(user: Omit<User, 'id' | 'createdAt' | 'lastLogin'> & { password: string }): Promise<User> {
    return this.request('/users', {
      method: 'POST',
      body: JSON.stringify(user),
    });
  }

  async updateUser(userId: string, user: Partial<User>): Promise<User> {
    return this.request(`/users/${userId}`, {
      method: 'PATCH',
      body: JSON.stringify(user),
    });
  }

  async deleteUser(userId: string): Promise<void> {
    return this.request(`/users/${userId}`, { method: 'DELETE' });
  }

  async getRoles(): Promise<string[]> {
    return this.request('/roles');
  }

  async getPermissions(): Promise<string[]> {
    return this.request('/permissions');
  }

  // Service Accounts
  async getServiceAccounts(): Promise<any[]> {
    return this.request('/service-accounts');
  }

  async createServiceAccount(account: { name: string; scopes: string[]; expiresAt?: string }): Promise<any> {
    return this.request('/service-accounts', {
      method: 'POST',
      body: JSON.stringify(account),
    });
  }

  async generateServiceAccountToken(accountId: string): Promise<{ token: string; tokenId: string }> {
    return this.request(`/service-accounts/${accountId}/tokens`, {
      method: 'POST',
    });
  }

  async revokeServiceAccountToken(accountId: string, tokenId: string): Promise<void> {
    return this.request(`/service-accounts/${accountId}/tokens/${tokenId}`, {
      method: 'DELETE',
    });
  }

  // Health/Probe endpoints (no auth required)
  async getHealth(): Promise<{ status: string }> {
    return fetch('/health').then(r => r.json());
  }

  async getReadiness(): Promise<{ status: string }> {
    return fetch('/health/ready').then(r => r.json());
  }

  async getLiveness(): Promise<{ status: string }> {
    return fetch('/health/live').then(r => r.json());
  }

  async getStartup(): Promise<{ status: string }> {
    return fetch('/health/startup').then(r => r.json());
  }
}

export const api = new ApiClient();

// Re-export types
export type {
  ClusterStatus,
  NodeStatus,
  ClusterConfig,
  User,
  Session,
  Operation,
  OperationStep,
  AlertRule,
  Alert,
  MetricQuery,
  MetricResult,
  KeyInfo,
  KeyScanResult,
  BackupInfo,
  BackupManifest,
  ApiError,
  PaginatedResponse,
  CreateClusterRequest,
  UpdateConfigRequest,
  CreateOperationRequest,
  AdmitNodeRequest,
  PromoteVoterRequest,
  DrainNodeRequest,
  RemoveNodeRequest,
} from './types';