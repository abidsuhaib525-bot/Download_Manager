// MyDLM kernel <-> user wire contract (Phase 8).
// Mirrored by crates/driverlink/src/protocol.rs. Keep both in lockstep.

#ifndef MYDLM_IOCTL_H
#define MYDLM_IOCTL_H

#include <ntddk.h>

#define MYDLM_WIRE_VERSION      1u
#define MYDLM_FLOW_EVENT_SIZE   128u
#define MYDLM_STATS_SIZE        32u
#define MYDLM_SUBSCRIBE_SIZE    12u
#define MYDLM_MAX_FIRST_BYTES   64u
#define MYDLM_QUEUE_CAPACITY    256u

#define MYDLM_DEVICE_NAME       L"\\Device\\MyDlmSniff"
#define MYDLM_DOS_NAME          L"\\DosDevices\\MyDlmSniff"
#define MYDLM_TDI_DEVICE_NAME   L"\\Device\\MyDlmTdiSniff"
#define MYDLM_TDI_DOS_NAME      L"\\DosDevices\\MyDlmTdiSniff"
#define MYDLM_POOL_TAG          'mDyM'

#define MYDLM_PROTO_TCP         6u
#define MYDLM_PROTO_UDP         17u

#define MYDLM_DIR_OUTBOUND      0u
#define MYDLM_DIR_INBOUND       1u
#define MYDLM_DIR_UNKNOWN       2u

#define MYDLM_AF_INET           2u
#define MYDLM_AF_INET6          23u

// CTL_CODE(FILE_DEVICE_UNKNOWN=0x22, fn, METHOD_BUFFERED=0, FILE_ANY_ACCESS=0)
#define MYDLM_CTL_CODE(fn) CTL_CODE(FILE_DEVICE_UNKNOWN, (fn), METHOD_BUFFERED, FILE_ANY_ACCESS)
#define IOCTL_MYDLM_REGISTER    MYDLM_CTL_CODE(0x800)
#define IOCTL_MYDLM_UNREGISTER  MYDLM_CTL_CODE(0x801)
#define IOCTL_MYDLM_READ_EVENT  MYDLM_CTL_CODE(0x802)
#define IOCTL_MYDLM_GET_STATS   MYDLM_CTL_CODE(0x803)

#pragma pack(push, 8)

typedef struct _MYDLM_FLOW_EVENT {
    UINT32 Size;                       // 0   = sizeof(MYDLM_FLOW_EVENT)
    UINT32 Version;                    // 4   = MYDLM_WIRE_VERSION
    UINT32 Pid;                        // 8
    UINT32 Protocol;                   // 12  IP protocol number
    UINT32 Direction;                  // 16  MYDLM_DIR_*
    UINT8  LocalAddr[16];              // 20  network byte order, 4 or 16 bytes
    UINT8  RemoteAddr[16];             // 36
    UINT16 LocalPort;                  // 52  host byte order
    UINT16 RemotePort;                 // 54  host byte order
    UINT8  AddressFamily;              // 56  MYDLM_AF_INET / MYDLM_AF_INET6
    UINT8  Reserved[3];                // 57
    UINT32 FirstBytesLen;              // 60  <= MYDLM_MAX_FIRST_BYTES
    UINT8  FirstBytes[MYDLM_MAX_FIRST_BYTES]; // 64
} MYDLM_FLOW_EVENT;

typedef struct _MYDLM_SUBSCRIBE {
    UINT32 Size;                       // 0   = sizeof(MYDLM_SUBSCRIBE)
    UINT32 Version;                    // 4   = MYDLM_WIRE_VERSION
    UINT32 Pid;                        // 8   0 = all processes
} MYDLM_SUBSCRIBE;

typedef struct _MYDLM_STATS {
    UINT32 Size;                       // 0   = sizeof(MYDLM_STATS)
    UINT32 Version;                    // 4   = MYDLM_WIRE_VERSION
    UINT64 EventsCaptured;             // 8
    UINT64 EventsDropped;              // 16
    UINT32 QueueDepth;                 // 24
    UINT32 QueueCapacity;              // 28
} MYDLM_STATS;

#pragma pack(pop)

C_ASSERT(sizeof(MYDLM_FLOW_EVENT) == MYDLM_FLOW_EVENT_SIZE);
C_ASSERT(sizeof(MYDLM_SUBSCRIBE) == MYDLM_SUBSCRIBE_SIZE);
C_ASSERT(sizeof(MYDLM_STATS) == MYDLM_STATS_SIZE);

#endif // MYDLM_IOCTL_H
