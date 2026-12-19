// Bounded, lock-protected flow event queue shared by the WFP and TDI drivers.
// All callers may run at <= DISPATCH_LEVEL; queue memory must be non-paged.

#ifndef MYDLM_QUEUE_H
#define MYDLM_QUEUE_H

#include "mydlm_ioctl.h"

typedef struct _MYDLM_EVENT_QUEUE {
    KSPIN_LOCK Lock;
    MYDLM_FLOW_EVENT Items[MYDLM_QUEUE_CAPACITY];
    ULONG Head;
    ULONG Tail;
    ULONG Count;
    UINT64 Captured;
    UINT64 Dropped;
    ULONG PidFilter;       // 0 = every process
    BOOLEAN Registered;
} MYDLM_EVENT_QUEUE;

static __inline VOID
MydlmQueueInit(_Out_ MYDLM_EVENT_QUEUE *q)
{
    RtlZeroMemory(q, sizeof(*q));
    KeInitializeSpinLock(&q->Lock);
}

static __inline VOID
MydlmQueueSetSubscription(_Inout_ MYDLM_EVENT_QUEUE *q, _In_ ULONG pid, _In_ BOOLEAN on)
{
    KIRQL oldIrql;
    KeAcquireSpinLock(&q->Lock, &oldIrql);
    q->Registered = on;
    q->PidFilter = on ? pid : 0;
    if (!on) {
        q->Head = 0;
        q->Tail = 0;
        q->Count = 0;
    }
    KeReleaseSpinLock(&q->Lock, oldIrql);
}

// Returns TRUE when the event was enqueued; full queue drops the newest event.
static __inline BOOLEAN
MydlmQueuePush(_Inout_ MYDLM_EVENT_QUEUE *q, _In_ const MYDLM_FLOW_EVENT *ev)
{
    KIRQL oldIrql;
    BOOLEAN ok = FALSE;

    KeAcquireSpinLock(&q->Lock, &oldIrql);
    if (!q->Registered || (q->PidFilter != 0 && q->PidFilter != ev->Pid)) {
        KeReleaseSpinLock(&q->Lock, oldIrql);
        return FALSE;
    }
    q->Captured++;
    if (q->Count >= MYDLM_QUEUE_CAPACITY) {
        q->Dropped++;
    } else {
        q->Items[q->Tail] = *ev;
        q->Tail = (q->Tail + 1u) % MYDLM_QUEUE_CAPACITY;
        q->Count++;
        ok = TRUE;
    }
    KeReleaseSpinLock(&q->Lock, oldIrql);
    return ok;
}

static __inline BOOLEAN
MydlmQueuePop(_Inout_ MYDLM_EVENT_QUEUE *q, _Out_ MYDLM_FLOW_EVENT *ev)
{
    KIRQL oldIrql;
    BOOLEAN ok = FALSE;

    KeAcquireSpinLock(&q->Lock, &oldIrql);
    if (q->Count > 0) {
        *ev = q->Items[q->Head];
        q->Head = (q->Head + 1u) % MYDLM_QUEUE_CAPACITY;
        q->Count--;
        ok = TRUE;
    }
    KeReleaseSpinLock(&q->Lock, oldIrql);
    return ok;
}

static __inline VOID
MydlmQueueStats(_Inout_ MYDLM_EVENT_QUEUE *q, _Out_ MYDLM_STATS *stats)
{
    KIRQL oldIrql;
    KeAcquireSpinLock(&q->Lock, &oldIrql);
    stats->Size = sizeof(MYDLM_STATS);
    stats->Version = MYDLM_WIRE_VERSION;
    stats->EventsCaptured = q->Captured;
    stats->EventsDropped = q->Dropped;
    stats->QueueDepth = q->Count;
    stats->QueueCapacity = MYDLM_QUEUE_CAPACITY;
    KeReleaseSpinLock(&q->Lock, oldIrql);
}

#endif // MYDLM_QUEUE_H
