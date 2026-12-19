// MyDLM legacy TDI filter driver (Phase 8, fallback for pre-WFP builds).
//
// Attaches as an upper filter over \Device\Tcp and \Device\Udp, observes
// TDI_CONNECT requests, and pushes bounded MYDLM_FLOW_EVENT records (flow
// metadata only, FirstBytesLen = 0) to the same 256-entry queue and the same
// four METHOD_BUFFERED IOCTLs as the WFP driver, exposed on
// \Device\MyDlmTdiSniff.
//
// It never blocks or modifies traffic; unknown IRPs pass straight down to the
// transport. Clean unload detaches every filter device and deletes the
// control device. Load either this driver or the WFP driver, not both.

#include <ntddk.h>
#include <tdikrnl.h>
#include "mydlm_ioctl.h"
#include "mydlm_queue.h"

#define MYDLM_TDI_TAG 'tDyM'
#define MYDLM_TDI_MAX_TRANSPORTS 2

typedef struct _MYDLM_TDI_FILTER {
    PDEVICE_OBJECT FilterDevice;
    PDEVICE_OBJECT LowerDevice;
    BOOLEAN Attached;
} MYDLM_TDI_FILTER;
typedef MYDLM_TDI_FILTER *PMYDLM_TDI_FILTER;

static PDEVICE_OBJECT g_ControlDevice = NULL;
static MYDLM_EVENT_QUEUE *g_Queue = NULL;
static MYDLM_TDI_FILTER g_Filters[MYDLM_TDI_MAX_TRANSPORTS];
static ULONG g_FilterCount = 0;

static VOID
MydlmTdiInitEvent(_Out_ MYDLM_FLOW_EVENT *ev, _In_ UINT32 pid)
{
    RtlZeroMemory(ev, sizeof(*ev));
    ev->Size = sizeof(*ev);
    ev->Version = MYDLM_WIRE_VERSION;
    ev->Pid = pid;
    ev->Direction = MYDLM_DIR_OUTBOUND;
    ev->FirstBytesLen = 0;
}

// Extract remote IPv4 address/port from a TDI_CONNECT request if present.
static BOOLEAN
MydlmTdiParseConnect(_In_ PIRP Irp, _Out_ MYDLM_FLOW_EVENT *ev)
{
    PIO_STACK_LOCATION sp = IoGetCurrentIrpStackLocation(Irp);
    PTDI_CONNECTION_INFORMATION ci;
    PTRANSPORT_ADDRESS ta;
    PTA_ADDRESS addr;
    TDI_ADDRESS_IP ip;

    if (sp->Parameters.DeviceIoControl.Type3InputBuffer == NULL) {
        return FALSE;
    }
    ci = (PTDI_CONNECTION_INFORMATION)sp->Parameters.DeviceIoControl.Type3InputBuffer;
    if (ci->RemoteAddress == NULL) {
        return FALSE;
    }
    ta = ci->RemoteAddress;
    if (ta->TAAddressCount < 1) {
        return FALSE;
    }
    addr = &ta->Address[0];
    if (addr->AddressType != TDI_ADDRESS_TYPE_IP || addr->AddressLength < sizeof(ip)) {
        return FALSE;
    }
    RtlCopyMemory(&ip, &addr->Address[0], sizeof(ip));
    ev->AddressFamily = MYDLM_AF_INET;
    ev->Protocol = MYDLM_PROTO_TCP;
    RtlCopyMemory(ev->RemoteAddr, &ip.in_addr, 4);
    ev->RemotePort = RtlUshortByteSwap(ip.sin_port);
    return TRUE;
}

static NTSTATUS
MydlmTdiPassDown(_In_ PDEVICE_OBJECT lower, _In_ PIRP Irp)
{
    IoSkipCurrentIrpStackLocation(Irp);
    return IoCallDriver(lower, Irp);
}

static NTSTATUS
MydlmTdiComplete(_In_ PIRP Irp, _In_ NTSTATUS status, _In_ ULONG_PTR info)
{
    Irp->IoStatus.Status = status;
    Irp->IoStatus.Information = info;
    IoCompleteRequest(Irp, IO_NO_INCREMENT);
    return status;
}

static NTSTATUS
MydlmTdiControl(_In_ PIRP Irp)
{
    PIO_STACK_LOCATION sp = IoGetCurrentIrpStackLocation(Irp);
    ULONG code = sp->Parameters.DeviceIoControl.IoControlCode;
    ULONG inLen = sp->Parameters.DeviceIoControl.InputBufferLength;
    ULONG outLen = sp->Parameters.DeviceIoControl.OutputBufferLength;
    PVOID buffer = Irp->AssociatedIrp.SystemBuffer;
    NTSTATUS status = STATUS_INVALID_DEVICE_REQUEST;
    ULONG_PTR info = 0;

    if (g_Queue == NULL) {
        return MydlmTdiComplete(Irp, STATUS_DEVICE_NOT_READY, 0);
    }
    switch (code) {
    case IOCTL_MYDLM_REGISTER: {
        MYDLM_SUBSCRIBE sub;
        if (inLen != sizeof(sub) || buffer == NULL) {
            status = STATUS_INFO_LENGTH_MISMATCH;
            break;
        }
        RtlCopyMemory(&sub, buffer, sizeof(sub));
        if (sub.Size != sizeof(sub) || sub.Version != MYDLM_WIRE_VERSION) {
            status = STATUS_REVISION_MISMATCH;
            break;
        }
        MydlmQueueSetSubscription(g_Queue, sub.Pid, TRUE);
        status = STATUS_SUCCESS;
        break;
    }
    case IOCTL_MYDLM_UNREGISTER:
        MydlmQueueSetSubscription(g_Queue, 0, FALSE);
        status = STATUS_SUCCESS;
        break;
    case IOCTL_MYDLM_READ_EVENT: {
        MYDLM_FLOW_EVENT ev;
        if (outLen < sizeof(ev) || buffer == NULL) {
            status = STATUS_BUFFER_TOO_SMALL;
            break;
        }
        if (MydlmQueuePop(g_Queue, &ev)) {
            RtlCopyMemory(buffer, &ev, sizeof(ev));
            info = sizeof(ev);
            status = STATUS_SUCCESS;
        } else {
            status = STATUS_NO_MORE_ENTRIES;
        }
        break;
    }
    case IOCTL_MYDLM_GET_STATS: {
        MYDLM_STATS stats;
        if (outLen < sizeof(stats) || buffer == NULL) {
            status = STATUS_BUFFER_TOO_SMALL;
            break;
        }
        MydlmQueueStats(g_Queue, &stats);
        RtlCopyMemory(buffer, &stats, sizeof(stats));
        info = sizeof(stats);
        status = STATUS_SUCCESS;
        break;
    }
    default:
        break;
    }
    return MydlmTdiComplete(Irp, status, info);
}

static NTSTATUS
MydlmTdiDispatch(_In_ PDEVICE_OBJECT device, _In_ PIRP Irp)
{
    PIO_STACK_LOCATION sp = IoGetCurrentIrpStackLocation(Irp);
    PMYDLM_TDI_FILTER filter;

    if (device == g_ControlDevice) {
        switch (sp->MajorFunction) {
        case IRP_MJ_CREATE:
        case IRP_MJ_CLOSE:
            return MydlmTdiComplete(Irp, STATUS_SUCCESS, 0);
        case IRP_MJ_DEVICE_CONTROL:
            return MydlmTdiControl(Irp);
        default:
            return MydlmTdiComplete(Irp, STATUS_INVALID_DEVICE_REQUEST, 0);
        }
    }

    filter = (PMYDLM_TDI_FILTER)device->DeviceExtension;
    if (filter == NULL || !filter->Attached || filter->LowerDevice == NULL) {
        return MydlmTdiComplete(Irp, STATUS_DEVICE_NOT_READY, 0);
    }

    if (sp->MajorFunction == IRP_MJ_INTERNAL_DEVICE_CONTROL &&
        sp->MinorFunction == TDI_CONNECT && g_Queue != NULL) {
        MYDLM_FLOW_EVENT ev;
        MydlmTdiInitEvent(&ev, 0);
        if (MydlmTdiParseConnect(Irp, &ev)) {
            (VOID)MydlmQueuePush(g_Queue, &ev);
        }
    }
    return MydlmTdiPassDown(filter->LowerDevice, Irp);
}

static NTSTATUS
MydlmTdiAttach(_In_ PDRIVER_OBJECT driver, _In_ PCWSTR transportName)
{
    NTSTATUS status;
    UNICODE_STRING name;
    PDEVICE_OBJECT transport = NULL;
    PDEVICE_OBJECT filterDevice = NULL;
    PDEVICE_OBJECT attached;
    PFILE_OBJECT fileObject = NULL;
    PMYDLM_TDI_FILTER filter;

    if (g_FilterCount >= MYDLM_TDI_MAX_TRANSPORTS) {
        return STATUS_INSUFFICIENT_RESOURCES;
    }
    RtlInitUnicodeString(&name, transportName);
    status = IoGetDeviceObjectPointer(&name, FILE_READ_ATTRIBUTES, &fileObject, &transport);
    if (!NT_SUCCESS(status)) {
        return status;
    }
    ObDereferenceObject(fileObject);

    status = IoCreateDevice(driver, sizeof(MYDLM_TDI_FILTER),
                            NULL, FILE_DEVICE_UNKNOWN, 0, FALSE, &filterDevice);
    if (!NT_SUCCESS(status)) {
        return status;
    }
    attached = IoAttachDeviceToDeviceStack(filterDevice, transport);
    if (attached == NULL) {
        IoDeleteDevice(filterDevice);
        return STATUS_NO_SUCH_DEVICE;
    }
    filter = (PMYDLM_TDI_FILTER)filterDevice->DeviceExtension;
    RtlZeroMemory(filter, sizeof(*filter));
    filter->FilterDevice = filterDevice;
    filter->LowerDevice = attached;
    filter->Attached = TRUE;

    filterDevice->Flags |= attached->Flags & (DO_BUFFERED_IO | DO_DIRECT_IO | DO_POWER_PAGABLE);
    filterDevice->DeviceType = attached->DeviceType;
    filterDevice->Characteristics = attached->Characteristics;
    filterDevice->Flags &= ~DO_DEVICE_INITIALIZING;

    g_Filters[g_FilterCount].FilterDevice = filter->FilterDevice;
    g_Filters[g_FilterCount].LowerDevice = filter->LowerDevice;
    g_Filters[g_FilterCount].Attached = TRUE;
    g_FilterCount++;
    return STATUS_SUCCESS;
}

static VOID
MydlmTdiDetachAll(VOID)
{
    ULONG i;
    for (i = 0; i < g_FilterCount; i++) {
        if (g_Filters[i].Attached && g_Filters[i].FilterDevice != NULL) {
            PMYDLM_TDI_FILTER filter =
                (PMYDLM_TDI_FILTER)g_Filters[i].FilterDevice->DeviceExtension;
            if (filter != NULL && filter->LowerDevice != NULL) {
                IoDetachDevice(filter->LowerDevice);
                filter->Attached = FALSE;
            }
            IoDeleteDevice(g_Filters[i].FilterDevice);
        }
        g_Filters[i].FilterDevice = NULL;
        g_Filters[i].LowerDevice = NULL;
        g_Filters[i].Attached = FALSE;
    }
    g_FilterCount = 0;
}

static VOID
MydlmTdiUnload(_In_ PDRIVER_OBJECT driver)
{
    UNREFERENCED_PARAMETER(driver);

    MydlmTdiDetachAll();
    if (g_ControlDevice != NULL) {
        UNICODE_STRING dos;
        RtlInitUnicodeString(&dos, MYDLM_TDI_DOS_NAME);
        IoDeleteSymbolicLink(&dos);
        IoDeleteDevice(g_ControlDevice);
        g_ControlDevice = NULL;
    }
    if (g_Queue != NULL) {
        ExFreePoolWithTag(g_Queue, MYDLM_POOL_TAG);
        g_Queue = NULL;
    }
}

NTSTATUS
DriverEntry(_In_ PDRIVER_OBJECT driver, _In_ PUNICODE_STRING registryPath)
{
    NTSTATUS status;
    UNICODE_STRING devName;
    UNICODE_STRING dosName;
    ULONG i;

    UNREFERENCED_PARAMETER(registryPath);

    g_Queue = ExAllocatePool2(POOL_FLAG_NON_PAGED, sizeof(MYDLM_EVENT_QUEUE), MYDLM_TDI_TAG);
    if (g_Queue == NULL) {
        return STATUS_INSUFFICIENT_RESOURCES;
    }
    MydlmQueueInit(g_Queue);

    RtlInitUnicodeString(&devName, MYDLM_TDI_DEVICE_NAME);
    status = IoCreateDevice(driver, 0, &devName, FILE_DEVICE_UNKNOWN,
                            FILE_DEVICE_SECURE_OPEN, FALSE, &g_ControlDevice);
    if (!NT_SUCCESS(status)) {
        ExFreePoolWithTag(g_Queue, MYDLM_TDI_TAG);
        g_Queue = NULL;
        return status;
    }
    RtlInitUnicodeString(&dosName, MYDLM_TDI_DOS_NAME);
    status = IoCreateSymbolicLink(&dosName, &devName);
    if (!NT_SUCCESS(status)) {
        IoDeleteDevice(g_ControlDevice);
        g_ControlDevice = NULL;
        ExFreePoolWithTag(g_Queue, MYDLM_TDI_TAG);
        g_Queue = NULL;
        return status;
    }

    for (i = 0; i <= IRP_MJ_MAXIMUM_FUNCTION; i++) {
        driver->MajorFunction[i] = MydlmTdiDispatch;
    }
    driver->DriverUnload = MydlmTdiUnload;

    // Legacy builds only: attach where the transports exist; both failing is
    // fatal, one failing (e.g. no UDP device) is tolerated.
    status = MydlmTdiAttach(driver, L"\\Device\\Tcp");
    if (!NT_SUCCESS(status)) {
        status = MydlmTdiAttach(driver, L"\\Device\\Udp");
        if (!NT_SUCCESS(status)) {
            MydlmTdiUnload(driver);
            return status;
        }
    } else {
        (VOID)MydlmTdiAttach(driver, L"\\Device\\Udp");
    }
    return STATUS_SUCCESS;
}
