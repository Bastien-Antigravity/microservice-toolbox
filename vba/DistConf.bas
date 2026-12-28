Attribute VB_Name = "DistConf"
' -----------------------------------------------------------------------------------------------
' ESSENTIAL PROCESS:
' Raw FFI declarations and C ABI v1 bridge bindings connecting VBA to the libdistconf Go CGO shared library.
' Failure Policy: Callers must validate DistConf_GetABIVersion() = DISTCONF_ABI_VERSION and DistConf_IsValid().
'
' DATA FLOW:
' 1. Input: Profile names, section/key requests, override paths, and address lookups from VBA callers.
' 2. Logic: Marshals calls across the C ABI v1 boundary into libdistconf.
' 3. Output: Raw C pointers, string buffers, error codes, and status codes returned to AppConfig.
'
' KEY PARAMETERS:
' - LIB_PATH: Portable library filename resolved by OS loader ("libdistconf.dylib" or "libdistconf.dll").
' - DISTCONF_ABI_VERSION: Required C ABI version (1).
' -----------------------------------------------------------------------------------------------

Option Explicit

Public Const DISTCONF_ABI_VERSION As Long = 1
Public Const DISTCONF_SUCCESS As Long = 0
Public Const DISTCONF_ERR_KEY_NOT_FOUND As Long = 3

#If Mac Then
    Private Const LIB_PATH As String = "libdistconf.dylib"
#Else
    Private Const LIB_PATH As String = "libdistconf.dll"
#End If

' Core Lifecycle & ABI Verification
' -----------------------------------------------------------------------------------------------
Public Declare PtrSafe Function DistConf_GetABIVersion Lib LIB_PATH () As Long
Public Declare PtrSafe Function DistConf_New Lib LIB_PATH (ByVal profile As String) As LongPtr
Public Declare PtrSafe Sub DistConf_Close Lib LIB_PATH (ByVal handle As LongPtr)
Public Declare PtrSafe Function DistConf_IsValid Lib LIB_PATH (ByVal handle As LongPtr) As LongLong
Public Declare PtrSafe Function DistConf_Sync Lib LIB_PATH (ByVal handle As LongPtr) As LongLong

' Data Access
' -----------------------------------------------------------------------------------------------
Public Declare PtrSafe Function DistConf_Get Lib LIB_PATH (ByVal handle As LongPtr, ByVal section As String, ByVal key As String) As LongPtr
Public Declare PtrSafe Function DistConf_GetAddress Lib LIB_PATH (ByVal handle As LongPtr, ByVal capability As String) As LongPtr
Public Declare PtrSafe Function DistConf_GetGRPCAddress Lib LIB_PATH (ByVal handle As LongPtr, ByVal capability As String) As LongPtr
Public Declare PtrSafe Function DistConf_GetRESTAddress Lib LIB_PATH (ByVal handle As LongPtr, ByVal capability As String) As LongPtr
Public Declare PtrSafe Function DistConf_GetCapability Lib LIB_PATH (ByVal handle As LongPtr, ByVal capability As String) As LongPtr
Public Declare PtrSafe Function DistConf_GetFullConfig Lib LIB_PATH (ByVal handle As LongPtr) As LongPtr

' Data Mutation & Overrides
' -----------------------------------------------------------------------------------------------
Public Declare PtrSafe Function DistConf_Set Lib LIB_PATH (ByVal handle As LongPtr, ByVal section As String, ByVal key As String, ByVal value As String) As LongLong
Public Declare PtrSafe Function DistConf_ShareConfig Lib LIB_PATH (ByVal handle As LongPtr, ByVal json As String) As LongLong
Public Declare PtrSafe Function DistConf_ApplyFileOverride Lib LIB_PATH (ByVal handle As LongPtr, ByVal filename As String) As LongPtr

' Live Callbacks
' -----------------------------------------------------------------------------------------------
Public Declare PtrSafe Sub DistConf_OnLiveConfUpdate Lib LIB_PATH (ByVal handle As LongPtr, ByVal callback As LongPtr)
Public Declare PtrSafe Sub DistConf_OnRegistryUpdate Lib LIB_PATH (ByVal handle As LongPtr, ByVal callback As LongPtr)

' Security & Diagnostics
' -----------------------------------------------------------------------------------------------
Public Declare PtrSafe Function DistConf_Decrypt Lib LIB_PATH (ByVal handle As LongPtr, ByVal ciphertext As String) As LongPtr
Public Declare PtrSafe Function DistConf_ValidateMandatoryServices Lib LIB_PATH (ByVal handle As LongPtr) As LongLong
Public Declare PtrSafe Function DistConf_GetLastError Lib LIB_PATH () As LongPtr
Public Declare PtrSafe Function DistConf_GetLastErrorCode Lib LIB_PATH () As LongLong

' Memory Management
' -----------------------------------------------------------------------------------------------
Public Declare PtrSafe Sub DistConf_FreeString Lib LIB_PATH (ByVal ptr As LongPtr)
