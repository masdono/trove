import { writable, derived } from 'svelte/store';
import type { ClusterStatus, NodeStatus, ClusterConfig } from '$api/types';

// Cluster status store
export const clusterStore = (() => {
  const { subscribe, set, update } = writable<ClusterStatus>({
    clusterId: '',
    status: 'unknown',
    leaderId: '',
    term: 0,
    voters: { configured: 0, reachable: 0, required: 0 },
    replicas: { desired: 0, ready: 0 },
    writeAvailable: false,
    controlDb: 'unknown',
    openIncidents: { critical: 0, warning: 0 },
    reasons: [],
    observedAt: new Date().toISOString(),
    ageMs: 0,
    stale: true,
  });

  let ws: WebSocket | null = null;
  let reconnectTimer: ReturnType<typeof setTimeout> | null = null;
  let connected = false;

  async function connect() {
    try {
      // Fetch initial status via REST
      const response = await fetch('/api/v1/cluster/status');
      if (response.ok) {
        const status = await response.json();
        set(status);
      }

      // Connect to SSE for real-time updates
      connectSSE();
    } catch (error) {
      console.error('Failed to connect to cluster:', error);
      scheduleReconnect();
    }
  }

  function connectSSE() {
    const eventSource = new EventSource('/api/v1/events');
    
    eventSource.onmessage = (event) => {
      try {
        const data = JSON.parse(event.data);
        if (data.type === 'cluster.status') {
          set(data.payload);
        }
      } catch (e) {
        console.error('Failed to parse SSE message:', e);
      }
    };

    eventSource.onerror = () => {
      eventSource.close();
      scheduleReconnect();
    };

    ws = eventSource as any;
    connected = true;
  }

  function scheduleReconnect() {
    if (reconnectTimer) return;
    reconnectTimer = setTimeout(() => {
      reconnectTimer = null;
      connectSSE();
    }, 5000);
  }

  function disconnect() {
    if (ws) {
      (ws as EventSource).close();
      ws = null;
    }
    if (reconnectTimer) {
      clearTimeout(reconnectTimer);
      reconnectTimer = null;
    }
    connected = false;
  }

  return {
    subscribe,
    connect,
    disconnect,
    get connected() { return connected; },
    // Helper methods
    get status() {
      let current: ClusterStatus;
      subscribe(s => current = s)();
      return current!;
    },
    isHealthy: derived(store => store, $store => $store.status === 'healthy'),
    isWritable: derived(store => store, $store => $store.writeAvailable),
    hasQuorum: derived(store => store, $store => $store.voters.reachable >= $store.voters.required),
  };
})();

// Nodes store
export const nodesStore = (() => {
  const { subscribe, set, update } = writable<NodeStatus[]>([]);

  async function fetchNodes() {
    try {
      const response = await fetch('/api/v1/nodes');
      if (response.ok) {
        const nodes = await response.json();
        set(nodes);
      }
    } catch (error) {
      console.error('Failed to fetch nodes:', error);
    }
  }

  return {
    subscribe,
    fetchNodes,
    set,
  };
})();

// Configuration store
export const configStore = (() => {
  const { subscribe, set, update } = writable<ClusterConfig | null>(null);
  let revision = '';

  async function fetchConfig() {
    try {
      const response = await fetch('/api/v1/config');
      if (response.ok) {
        const config = await response.json();
        revision = response.headers.get('ETag') || '';
        set(config);
      }
    } catch (error) {
      console.error('Failed to fetch config:', error);
    }
  }

  async function updateConfig(config: Partial<ClusterConfig>) {
    const response = await fetch('/api/v1/config', {
      method: 'PUT',
      headers: {
        'Content-Type': 'application/json',
        'If-Match': revision,
      },
      body: JSON.stringify(config),
    });

    if (response.ok) {
      revision = response.headers.get('ETag') || '';
      await fetchConfig();
      return true;
    }
    return false;
  }

  return {
    subscribe,
    fetchConfig,
    updateConfig,
    get revision() { return revision; },
  };
})();

// Operations store
export const operationsStore = (() => {
  const { subscribe, set, update } = writable<any[]>([]);
  let polling = false;

  async function fetchOperations() {
    try {
      const response = await fetch('/api/v1/operations');
      if (response.ok) {
        const ops = await response.json();
        set(ops);
      }
    } catch (error) {
      console.error('Failed to fetch operations:', error);
    }
  }

  async function createOperation(operation: any) {
    const response = await fetch('/api/v1/operations', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify(operation),
    });
    if (response.ok) {
      const op = await response.json();
      update(ops => [op, ...ops]);
      return op;
    }
    throw new Error('Failed to create operation');
  }

  function startPolling() {
    if (polling) return;
    polling = true;
    const poll = async () => {
      if (!polling) return;
      await fetchOperations();
      setTimeout(poll, 5000);
    };
    poll();
  }

  function stopPolling() {
    polling = false;
  }

  return {
    subscribe,
    fetchOperations,
    createOperation,
    startPolling,
    stopPolling,
  };
})();