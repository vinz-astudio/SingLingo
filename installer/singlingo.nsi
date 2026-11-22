Unicode true
!include "MUI2.nsh"
!include "nsDialogs.nsh"

!define APP_NAME "SingLingo"
!define APP_VERSION "1.0.0"
!define APP_EXE "SingLingo.exe"
!define UNINSTALL_KEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\SingLingo"

Name "${APP_NAME} ${APP_VERSION}"
OutFile "..\SingLingo-Setup.exe"
InstallDir "$LOCALAPPDATA\SingLingo"
InstallDirRegKey HKCU "Software\SingLingo" "InstallDir"
RequestExecutionLevel user
SetCompressor zlib

!define MUI_ICON "..\tauri_app\src-tauri\icons\icon.ico"
!define MUI_UNICON "..\tauri_app\src-tauri\icons\icon.ico"
!define MUI_ABORTWARNING
!define MUI_FINISHPAGE_RUN "$INSTDIR\${APP_EXE}"
!define MUI_FINISHPAGE_RUN_TEXT "立即启动 SingLingo"

Var AiModeDialog
Var RadioOff
Var RadioAdv
Var RadioApi
Var SelectedAiMode

!insertmacro MUI_PAGE_WELCOME
!insertmacro MUI_PAGE_COMPONENTS
Page custom AiModePageCreate AiModePageLeave
!insertmacro MUI_PAGE_DIRECTORY
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_PAGE_FINISH

!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES

!insertmacro MUI_LANGUAGE "SimpChinese"

Function .onInit
  StrCpy $SelectedAiMode "off"
FunctionEnd

Function AiModePageCreate
  !insertmacro MUI_HEADER_TEXT "选择 AI 伴学模式" "预设默认 AI 模式与对应模型下载（之后也可在软件「设置」中随时切换）"
  nsDialogs::Create 1018
  Pop $AiModeDialog
  ${If} $AiModeDialog == error
    Abort
  ${EndIf}

  ${NSD_CreateRadioButton} 0 2u 98% 15u "轻量伴学（默认推荐 · 免下载）"
  Pop $RadioOff
  ${NSD_CreateLabel} 14u 18u 94% 22u "使用内置词典、短语库与本地笔记，不占额外磁盘与内存，装完即用。"
  Pop $0

  ${NSD_CreateRadioButton} 0 44u 98% 15u "内置离线 AI（智能对话 + 深度精讲 · 约 2.58 GB）"
  Pop $RadioAdv
  ${NSD_CreateLabel} 14u 60u 94% 22u "安装时自动下载离线 AI 模型，支持全离线英语对话与歌词深度解析。"
  Pop $0

  ${NSD_CreateRadioButton} 0 86u 98% 15u "在线大模型 API（免装本地模型）"
  Pop $RadioApi
  ${NSD_CreateLabel} 14u 102u 94% 22u "不下载本地大模型；装完后直接在软件「设置」填入 API 地址与密钥即可。"
  Pop $0

  ${If} $SelectedAiMode == "advanced"
    ${NSD_Check} $RadioAdv
  ${ElseIf} $SelectedAiMode == "api"
    ${NSD_Check} $RadioApi
  ${Else}
    ${NSD_Check} $RadioOff
  ${EndIf}

  nsDialogs::Show
FunctionEnd

Function AiModePageLeave
  ${NSD_GetState} $RadioAdv $0
  ${If} $0 == ${BST_CHECKED}
    StrCpy $SelectedAiMode "advanced"
  ${Else}
    ${NSD_GetState} $RadioApi $0
    ${If} $0 == ${BST_CHECKED}
      StrCpy $SelectedAiMode "api"
    ${Else}
      StrCpy $SelectedAiMode "off"
    ${EndIf}
  ${EndIf}
FunctionEnd

Section "SingLingo 主程序与内置词典/曲库（必选）" SEC_CORE
  SectionIn RO
  SetOutPath "$INSTDIR"
  File "..\SingLingo.exe"
  File "..\setup_env.bat"
  File "..\requirements.txt"
  File "install_deps.ps1"

  SetOutPath "$INSTDIR\backend"
  File "..\backend\*.py"

  SetOutPath "$INSTDIR\backend\data"
  File "..\backend\data\*.json"

  SetOutPath "$INSTDIR\media"
  File "..\media\library.json"
  File "..\media\*.mp3"

  DetailPrint "正在写入预设 AI 模式：$SelectedAiMode"
  nsExec::ExecToLog 'powershell -NoProfile -ExecutionPolicy Bypass -File "$INSTDIR\install_deps.ps1" -InstDir "$INSTDIR" -Mode writemode -AiMode "$SelectedAiMode"'

  ${If} $SelectedAiMode == "advanced"
    DetailPrint "您已选择「本地 4B AI 模式」，正在下载模型与运行时（约 2.58 GB）..."
    nsExec::ExecToLog 'powershell -NoProfile -ExecutionPolicy Bypass -File "$INSTDIR\install_deps.ps1" -InstDir "$INSTDIR" -Mode ai4b'
  ${EndIf}

  WriteUninstaller "$INSTDIR\Uninstall.exe"

  WriteRegStr HKCU "Software\SingLingo" "InstallDir" "$INSTDIR"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "DisplayName" "${APP_NAME}"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "DisplayVersion" "${APP_VERSION}"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "Publisher" "SingLingo"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "DisplayIcon" "$INSTDIR\${APP_EXE}"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "UninstallString" '"$INSTDIR\Uninstall.exe"'
  WriteRegDWORD HKCU "${UNINSTALL_KEY}" "NoModify" 1
  WriteRegDWORD HKCU "${UNINSTALL_KEY}" "NoRepair" 1

  CreateDirectory "$SMPROGRAMS\${APP_NAME}"
  CreateShortcut "$SMPROGRAMS\${APP_NAME}\${APP_NAME}.lnk" "$INSTDIR\${APP_EXE}" "" "$INSTDIR\${APP_EXE}" 0
  CreateShortcut "$SMPROGRAMS\${APP_NAME}\环境与模型配置助手.lnk" "$INSTDIR\setup_env.bat"
  CreateShortcut "$SMPROGRAMS\${APP_NAME}\卸载 ${APP_NAME}.lnk" "$INSTDIR\Uninstall.exe"
  CreateShortcut "$DESKTOP\${APP_NAME}.lnk" "$INSTDIR\${APP_EXE}" "" "$INSTDIR\${APP_EXE}" 0
SectionEnd

Section "英语语法分词与搜歌包 (spaCy + 联网搜歌)" SEC_LANG
  DetailPrint "正在检查 Python 环境并安装英语语法分词与搜歌组件..."
  nsExec::ExecToLog 'powershell -NoProfile -ExecutionPolicy Bypass -File "$INSTDIR\install_deps.ps1" -InstDir "$INSTDIR" -Mode lang'
SectionEnd

!insertmacro MUI_FUNCTION_DESCRIPTION_BEGIN
  !insertmacro MUI_DESCRIPTION_TEXT ${SEC_CORE} "含桌面播放器、内置词典、起始曲库与桌面快捷方式，装完即可直接听歌学英语。"
  !insertmacro MUI_DESCRIPTION_TEXT ${SEC_LANG} "支持联网搜歌下载与英文词性分词。若本机没有 Python，将自动配置便携版。"
!insertmacro MUI_FUNCTION_DESCRIPTION_END

Section "Uninstall"
  Delete "$DESKTOP\${APP_NAME}.lnk"
  RMDir /r "$SMPROGRAMS\${APP_NAME}"
  RMDir /r "$INSTDIR\backend"
  RMDir /r "$INSTDIR\media"
  RMDir /r "$INSTDIR\python"
  Delete "$INSTDIR\${APP_EXE}"
  Delete "$INSTDIR\setup_env.bat"
  Delete "$INSTDIR\requirements.txt"
  Delete "$INSTDIR\install_deps.ps1"
  Delete "$INSTDIR\Uninstall.exe"
  RMDir "$INSTDIR"
  DeleteRegKey HKCU "Software\SingLingo"
  DeleteRegKey HKCU "${UNINSTALL_KEY}"
SectionEnd
