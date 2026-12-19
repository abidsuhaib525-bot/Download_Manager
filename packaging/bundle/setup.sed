[Version]
Class=IEXPRESS
SEDVersion=3
[Options]
PackagePurpose=InstallApp
ShowInstallProgramWindow=1
HideExtractAnimation=0
UseLongFileName=1
InsideCompressed=0
CAB_FixedSize=0
CAB_ResvCodeSigning=0
RebootMode=N
InstallPrompt=%InstallPrompt%
DisplayLicense=%DisplayLicense%
FinishMessage=%FinishMessage%
TargetName=%TargetName%
FriendlyName=%FriendlyName%
AppLaunched=%AppLaunched%
PostInstallCmd=%PostInstallCmd%
AdminQuietInstCmd=%AdminQuietInstCmd%
UserQuietInstCmd=%UserQuietInstCmd%
SourceFiles=SourceFiles
[Strings]
InstallPrompt=
DisplayLicense=
FinishMessage=MyDLM installed.
TargetName=C:\Users\SUHAIB~1\DOCUME~1\IDM\mydlm\PACKAG~1\MyDLM-Setup.exe
FriendlyName=MyDLM Setup 1.0.0
AppLaunched=cmd.exe /c install.cmd
PostInstallCmd=<None>
AdminQuietInstCmd=cmd.exe /c install.cmd
UserQuietInstCmd=cmd.exe /c install.cmd
FILE0="mydlm-setup.exe"
FILE1="payload.zip"
FILE2="install.cmd"
FILE3="uninstall.cmd"
[SourceFiles]
SourceFiles0=C:\Users\SUHAIB~1\DOCUME~1\IDM\mydlm\PACKAG~1\bundle\
[SourceFiles0]
%FILE0%=
%FILE1%=
%FILE2%=
%FILE3%=