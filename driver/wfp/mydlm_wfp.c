// MyDLM WFP callout driver (Phase 8).
//
// Observes IPv4/IPv6 flow establishment at ALE_FLOW_ESTABLISHED via an
// inspection callout (never blocks), pushes bounded MYDLM_FLOW_EVENT records
// to a 256-entry queue, and exposes four METHOD_BUFFERED IOCTLs on
// \Device\MyDlmSniff. Unload removes filters, callouts, sublayer and device in
// reverse order.
//
// FirstBytes stays empty in this driver (ALE has no payload); the legacy TDI
// filter captures plaintext request prefixes. No TLS URL claims here.

#include <ntddk.h>
#include <initguid.h>
#include <fwpsk.h>
#include <fwpmk.h>
#include "mydlm_ioctl.h"
#include "mydlm_queue.h"

#define MYDLM_WFP_TAG 'fWyM'

static PDEVICE_OBJECT g_Device = NULL;
static HANDLE g_Engine = NULL;
static MYDLM_EVENT_QUEUE *g_Queue = NULL;
static UINT32 g_CalloutIdV4 = 0;
static UINT32 g_CalloutIdV6 = 0;
static UINT32 g_FilterIdV4 = 0;
static UINT32 g_FilterIdV6 = 0;
static BOOLEAN g_SublayerAdded = FALSE;
static BOOLEAN g_CalloutAddedV4 = FALSE;
static BOOLEAN g_CalloutAddedV6 = FALSE;
static BOOLEAN g_CalloutRegisteredV4 = FALSE;
static BOOLEAN g_CalloutRegisteredV6 = FALSE;

// {7A1C2E30-5B4D-4C8E-9F01-1A2B3C4D5E60}
DEFINE_GUID(MYDLM_SUBLAYER_KEY, 0x7a1c2e30, 0x5b4d, 0x4c8e, 0x9f, 0x01, 0x1a, 0x2b, 0x3c, 0x4d, 0x5e, 0x60);
// {7A1C2E31-5B4D-4C8E-9F01-1A2B3C4D5E61}
DEFINE_GUID(MYDLM_CALLOUT_KEY_V4, 0x7a1c2e31, 0x5b4d, 0x4c8e, 0x9f, 0x01, 0x1a, 0x2b, 0x3c, 0x4d, 0x5e, 0x61);
// {7A1C2E32-5B4D-4C8E-9F01-1A2B3C4D5E62}
DEFINE_GUID(MYDLM_CALLOUT_KEY_V6, 0x7a1c2e32, 0x5b4d, 0x4c8e, 0x9f, 0x01, 0x1a, 0x2b, 0x3c, 0x4d, 0x5e, 0x62);
// {7A1C2E33-5B4D-4C8E-9F01-1A2B3C4D5E63}
DEFINE_GUID(MYDLM_FILTER_KEY_V4, 0x7a1c2e33, 0x5b4d, 0x4c8e, 0x9f, 0x01, 0x1a, 0x2b, 0x3c, 0x4d, 0x5e, 0x63);
// {7A1C2E34-5B4D-4C8E-9F01-1A2B3C4D5E64}
DEFINE_GUID(MYDLM_FILTER_KEY_V6, 0x7a1c2e34, 0x5b4d, 0x4c8e, 0x9f, 0x01, 0x1a, 0x2b, 0x3c, 0x4d, 0x5e, 0x64);

static VOID
MydlmInitEvent(_Out_ MYDLM_FLOW_EVENT *ev)
{
    RtlZeroMemory(ev, sizeof(*ev));
    ev->Size = sizeof(*ev);
    ev->Version = MYDLM_WIRE_VERSION;
    ev->Direction = MYDLM_DIR_UNKNOWN;
}

static NTSTATUS NTAPI
MydlmCalloutNotify(
    _In_ FWPS_CALLOUT_NOTIFY_TYPE notifyType,
    _In_ const GUID *filterKey,
    _Inout_ FWPS_FILTER0 *filter)
{
    UNREFERENCED_PARAMETER(notifyType);
    UNREFERENCED_PARAMETER(filterKey);
    UNREFERENCED_PARAMETER(filter);
    return STATUS_SUCCESS;
}

static VOID NTAPI
MydlmAleClassifyV4(
    _In_ const FWPS_INCOMING_VALUES0 *inFixedValues,
    _In_ const FWPS_INCOMING_METADATA_VALUES0 *inMetaValues,
    _Inout_opt_ VOID *layerData,
    _In_opt_ const FWPS_FILTER0 *filter,
    _In_ UINT64 flowContext,
    _Inout_ FWPS_CLASSIFY_OUT0 *classifyOut)
{
    MYDLM_FLOW_EVENT ev;
    UINT32 local;

    UNREFERENCED_PARAMETER(layerData);
    UNREFERENCED_PARAMETER(filter);
    UNREFERENCED_PARAMETER(flowContext);

    classifyOut->actionType = FWP_ACTION_PERMIT;
    if ((classifyOut->rights & FWPS_RIGHT_ACTION_WRITE) != 0) {
        classifyOut->rights &= ~FWPS_RIGHT_ACTION_WRITE;
    }
    if (g_Queue == NULL) {
        return;
    }

    MydlmInitEvent(&ev);
    ev.AddressFamily = MYDLM_AF_INET;
    ev.Protocol = (UINT32)inFixedValues->incomingValue[
        FWPS_FIELD_ALE_FLOW_ESTABLISHED_V4_IP_PROTOCOL].value.uint8;
    local = RtlUlongByteSwap(inFixedValues->incomingValue[
        FWPS_FIELD_ALE_FLOW_ESTABLISHED_V4_IP_LOCAL_ADDRESS].value.uint32);
    RtlCopyMemory(ev.LocalAddr, &local, 4);
    local = RtlUlongByteSwap(inFixedValues->incomingValue[
        FWPS_FIELD_ALE_FLOW_ESTABLISHED_V4_IP_REMOTE_ADDRESS].value.uint32);
    RtlCopyMemory(ev.RemoteAddr, &local, 4);
    ev.LocalPort = inFixedValues->incomingValue[
        FWPS_FIELD_ALE_FLOW_ESTABLISHED_V4_IP_LOCAL_PORT].value.uint16;
    ev.RemotePort = inFixedValues->incomingValue[
        FWPS_FIELD_ALE_FLOW_ESTABLISHED_V4_IP_REMOTE_PORT].value.uint16;
    if (inMetaValues != NULL && inMetaValues->processId != 0) {
        ev.Pid = (UINT32)(UINT_PTR)inMetaValues->processId;
    }
    ev.FirstBytesLen = 0;
    (VOID)MydlmQueuePush(g_Queue, &ev);
}

static VOID NTAPI
MydlmAleClassifyV6(
    _In_ const FWPS_INCOMING_VALUES0 *inFixedValues,
    _In_ const FWPS_INCOMING_METADATA_VALUES0 *inMetaValues,
    _Inout_opt_ VOID *layerData,
    _In_opt_ const FWPS_FILTER0 *filter,
    _In_ UINT64 flowContext,
    _Inout_ FWPS_CLASSIFY_OUT0 *classifyOut)
{
    MYDLM_FLOW_EVENT ev;
    const FWP_BYTE_ARRAY16 *addr;

    UNREFERENCED_PARAMETER(layerData);
    UNREFERENCED_PARAMETER(filter);
    UNREFERENCED_PARAMETER(flowContext);

    classifyOut->actionType = FWP_ACTION_PERMIT;
    if ((classifyOut->rights & FWPS_RIGHT_ACTION_WRITE) != 0) {
        classifyOut->rights &= ~FWPS_RIGHT_ACTION_WRITE;
    }
    if (g_Queue == NULL) {
        return;
    }

    MydlmInitEvent(&ev);
    ev.AddressFamily = MYDLM_AF_INET6;
    ev.Protocol = (UINT32)inFixedValues->incomingValue[
        FWPS_FIELD_ALE_FLOW_ESTABLISHED_V6_IP_PROTOCOL].value.uint8;
    addr = inFixedValues->incomingValue[
        FWPS_FIELD_ALE_FLOW_ESTABLISHED_V6_IP_LOCAL_ADDRESS].value.byteArray16;
    RtlCopyMemory(ev.LocalAddr, addr->byteArray16, 16);
    addr = inFixedValues->incomingValue[
        FWPS_FIELD_ALE_FLOW_ESTABLISHED_V6_IP_REMOTE_ADDRESS].value.byteArray16;
    RtlCopyMemory(ev.RemoteAddr, addr->byteArray16, 16);
    ev.LocalPort = inFixedValues->incomingValue[
        FWPS_FIELD_ALE_FLOW_ESTABLISHED_V6_IP_LOCAL_PORT].value.uint16;
    ev.RemotePort = inFixedValues->incomingValue[
        FWPS_FIELD_ALE_FLOW_ESTABLISHED_V6_IP_REMOTE_PORT].value.uint16;
    if (inMetaValues != NULL && inMetaValues->processId != 0) {
        ev.Pid = (UINT32)(UINT_PTR)inMetaValues->processId;
    }
    ev.FirstBytesLen = 0;
    (VOID)MydlmQueuePush(g_Queue, &ev);
}

static NTSTATUS
MydlmWfpRegister(_In_ PDEVICE_OBJECT device)
{
    NTSTATUS status;
    FWPS_CALLOUT0 sCallout;
    FWPM_CALLOUT0 mCallout;
    FWPM_FILTER0 filter;
    FWPM_SUBLAYER0 sublayer;
    UINT64 filterId = 0;

    status = FwpmEngineOpen0(NULL, RPC_C_AUTHN_WINNT, NULL, NULL, &g_Engine);
    if (!NT_SUCCESS(status)) {
        return status;
    }

    RtlZeroMemory(&sublayer, sizeof(sublayer));
    sublayer.subLayerKey = MYDLM_SUBLAYER_KEY;
    sublayer.displayData.name = L"MyDLM Sniffer";
    sublayer.weight = 0x8000;
    status = FwpmSubLayerAdd0(g_Engine, &sublayer, NULL);
    if (!NT_SUCCESS(status)) {
        return status;
    }
    g_SublayerAdded = TRUE;

    // IPv4 callout
    RtlZeroMemory(&sCallout, sizeof(sCallout));
    sCallout.calloutKey = MYDLM_CALLOUT_KEY_V4;
    sCallout.flags = 0;
    sCallout.classifyFn = MydlmAleClassifyV4;
    sCallout.notifyFn = MydlmCalloutNotify;
    status = FwpsCalloutRegister0(device, &sCallout, &g_CalloutIdV4);
    if (!NT_SUCCESS(status)) {
        return status;
    }
    g_CalloutRegisteredV4 = TRUE;

    RtlZeroMemory(&mCallout, sizeof(mCallout));
    mCallout.calloutKey = MYDLM_CALLOUT_KEY_V4;
    mCallout.displayData.name = L"MyDLM Flow Sniffer V4";
    mCallout.applicableLayer = FWPM_LAYER_ALE_FLOW_ESTABLISHED_V4;
    status = FwpmCalloutAdd0(g_Engine, &mCallout, NULL, NULL);
    if (!NT_SUCCESS(status)) {
        return status;
    }
    g_CalloutAddedV4 = TRUE;

    RtlZeroMemory(&filter, sizeof(filter));
    filter.filterKey = MYDLM_FILTER_KEY_V4;
    filter.displayData.name = L"MyDLM Flow Filter V4";
    filter.layerKey = FWPM_LAYER_ALE_FLOW_ESTABLISHED_V4;
    filter.subLayerKey = MYDLM_SUBLAYER_KEY;
    filter.weight.type = FWP_EMPTY;
    filter.action.type = FWP_ACTION_CALLOUT_INSPECTION;
    filter.action.calloutKey = MYDLM_CALLOUT_KEY_V4;
    status = FwpmFilterAdd0(g_Engine, &filter, NULL, &filterId);
    if (!NT_SUCCESS(status)) {
        return status;
    }
    g_FilterIdV4 = (UINT32)filterId;

    // IPv6 callout
    RtlZeroMemory(&sCallout, sizeof(sCallout));
    sCallout.calloutKey = MYDLM_CALLOUT_KEY_V6;
    sCallout.flags = 0;
    sCallout.classifyFn = MydlmAleClassifyV6;
    sCallout.notifyFn = MydlmCalloutNotify;
    status = FwpsCalloutRegister0(device, &sCallout, &g_CalloutIdV6);
    if (!NT_SUCCESS(status)) {
        return status;
    }
    g_CalloutRegisteredV6 = TRUE;

    RtlZeroMemory(&mCallout, sizeof(mCallout));
    mCallout.calloutKey = MYDLM_CALLOUT_KEY_V6;
    mCallout.displayData.name = L"MyDLM Flow Sniffer V6";
    mCallout.applicableLayer = FWPM_LAYER_ALE_FLOW_ESTABLISHED_V6;
    status = FwpmCalloutAdd0(g_Engine, &mCallout, NULL, NULL);
    if (!NT_SUCCESS(status)) {
        return status;
    }
    g_CalloutAddedV6 = TRUE;

    RtlZeroMemory(&filter, sizeof(filter));
    filter.filterKey = MYDLM_FILTER_KEY_V6;
    filter.displayData.name = L"MyDLM Flow Filter V6";
    filter.layerKey = FWPM_LAYER_ALE_FLOW_ESTABLISHED_V6;
    filter.subLayerKey = MYDLM_SUBLAYER_KEY;
    filter.weight.type = FWP_EMPTY;
    filter.action.type = FWP_ACTION_CALLOUT_INSPECTION;
    filter.action.calloutKey = MYDLM_CALLOUT_KEY_V6;
    status = FwpmFilterAdd0(g_Engine, &filter, NULL, &filterId);
    if (!NT_SUCCESS(status)) {
        return status;
    }
    g_FilterIdV6 = (UINT32)filterId;
    return STATUS_SUCCESS;
}

static VOID
MydlmWfpUnregister(VOID)
{
    if (g_Engine != NULL) {
        if (g_FilterIdV4 != 0) {
            (VOID)FwpmFilterDeleteById0(g_Engine, (UINT64)g_FilterIdV4);
            g_FilterIdV4 = 0;
        }
        if (g_FilterIdV6 != 0) {
            (VOID)FwpmFilterDeleteById0(g_Engine, (UINT64)g_FilterIdV6);
            g_FilterIdV6 = 0;
        }
        if (g_CalloutAddedV4) {
            (VOID)FwpmCalloutDeleteByKey0(g_Engine, &MYDLM_CALLOUT_KEY_V4);
            g_CalloutAddedV4 = FALSE;
        }
        if (g_CalloutAddedV6) {
            (VOID)FwpmCalloutDeleteByKey0(g_Engine, &MYDLM_CALLOUT_KEY_V6);
            g_CalloutAddedV6 = FALSE;
        }
        if (g_SublayerAdded) {
            (VOID)FwpmSubLayerDeleteByKey0(g_Engine, &MYDLM_SUBLAYER_KEY);
            g_SublayerAdded = FALSE;
        }
        FwpmEngineClose0(g_Engine);
        g_Engine = NULL;
    }
    if (g_CalloutRegisteredV4) {
        (VOID)FwpsCalloutUnregisterById0(g_CalloutIdV4);
        g_CalloutRegisteredV4 = FALSE;
    }
    if (g_CalloutRegisteredV6) {
        (VOID)FwpsCalloutUnregisterById0(g_CalloutIdV6);
        g_CalloutRegisteredV6 = FALSE;
    }
}

static NTSTATUS
MydlmCompleteIrp(_In_ PIRP Irp, _In_ NTSTATUS status, _In_ ULONG_PTR info)
{
    Irp->IoStatus.Status = status;
    Irp->IoStatus.Information = info;
    IoCompleteRequest(Irp, IO_NO_INCREMENT);
    return status;
}

static NTSTATUS
MydlmDeviceControl(_In_ PDEVICE_OBJECT device, _In_ PIRP Irp)
{
    PIO_STACK_LOCATION sp = IoGetCurrentIrpStackLocation(Irp);
    ULONG code = sp->Parameters.DeviceIoControl.IoControlCode;
    ULONG inLen = sp->Parameters.DeviceIoControl.InputBufferLength;
    ULONG outLen = sp->Parameters.DeviceIoControl.OutputBufferLength;
    PVOID buffer = Irp->AssociatedIrp.SystemBuffer;
    NTSTATUS status = STATUS_INVALID_DEVICE_REQUEST;
    ULONG_PTR info = 0;

    UNREFERENCED_PARAMETER(device);

    if (g_Queue == NULL) {
        return MydlmCompleteIrp(Irp, STATUS_DEVICE_NOT_READY, 0);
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
    return MydlmCompleteIrp(Irp, status, info);
}

static NTSTATUS
MydlmDispatch(_In_ PDEVICE_OBJECT device, _In_ PIRP Irp)
{
    PIO_STACK_LOCATION sp = IoGetCurrentIrpStackLocation(Irp);
    switch (sp->MajorFunction) {
    case IRP_MJ_CREATE:
    case IRP_MJ_CLOSE:
        return MydlmCompleteIrp(Irp, STATUS_SUCCESS, 0);
    case IRP_MJ_DEVICE_CONTROL:
        return MydlmDeviceControl(device, Irp);
    default:
        return MydlmCompleteIrp(Irp, STATUS_INVALID_DEVICE_REQUEST, 0);
    }
}

static VOID
MydlmUnload(_In_ PDRIVER_OBJECT driver)
{
    UNREFERENCED_PARAMETER(driver);

    MydlmWfpUnregister();
    if (g_Device != NULL) {
        UNICODE_STRING dos;
        RtlInitUnicodeString(&dos, MYDLM_DOS_NAME);
        IoDeleteSymbolicLink(&dos);
        IoDeleteDevice(g_Device);
        g_Device = NULL;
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
    PDEVICE_OBJECT device = NULL;
    ULONG i;

    UNREFERENCED_PARAMETER(registryPath);

    g_Queue = ExAllocatePool2(POOL_FLAG_NON_PAGED, sizeof(MYDLM_EVENT_QUEUE), MYDLM_POOL_TAG);
    if (g_Queue == NULL) {
        return STATUS_INSUFFICIENT_RESOURCES;
    }
    MydlmQueueInit(g_Queue);

    RtlInitUnicodeString(&devName, MYDLM_DEVICE_NAME);
    status = IoCreateDevice(driver, 0, &devName, FILE_DEVICE_UNKNOWN,
                            FILE_DEVICE_SECURE_OPEN, FALSE, &device);
    if (!NT_SUCCESS(status)) {
        ExFreePoolWithTag(g_Queue, MYDLM_POOL_TAG);
        g_Queue = NULL;
        return status;
    }
    RtlInitUnicodeString(&dosName, MYDLM_DOS_NAME);
    status = IoCreateSymbolicLink(&dosName, &devName);
    if (!NT_SUCCESS(status)) {
        IoDeleteDevice(device);
        ExFreePoolWithTag(g_Queue, MYDLM_POOL_TAG);
        g_Queue = NULL;
        return status;
    }

    for (i = 0; i <= IRP_MJ_MAXIMUM_FUNCTION; i++) {
        driver->MajorFunction[i] = MydlmDispatch;
    }
    driver->DriverUnload = MydlmUnload;

    status = MydlmWfpRegister(device);
    if (!NT_SUCCESS(status)) {
        MydlmWfpUnregister();
        IoDeleteSymbolicLink(&dosName);
        IoDeleteDevice(device);
        ExFreePoolWithTag(g_Queue, MYDLM_POOL_TAG);
        g_Queue = NULL;
        return status;
    }
    g_Device = device;
    return STATUS_SUCCESS;
}
