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
!define MUI_COMPONENTSPAGE_SMALLDESC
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

  ${NSD_CreateRadioButton} 0 4u 100% 14u "轻量伴学（默认推荐 · 零配置即用）"
  Pop $RadioOff
  ${NSD_CreateLabel} 14u 18u 92% 22u "仅用内置 Oxford 5000 词典、短语库与本地笔记，不下载大模型，低内存/普通电脑均可流畅运行。"
  Pop $0

  ${NSD_CreateRadioButton} 0 44u 100% 14u "本地 4B AI 模型（离线对话 + 整句精讲 · 需下载约 2.58 GB）"
  Pop $RadioAdv
  ${NSD_CreateLabel} 14u 58u 92% 24u "选择此项将在安装时自动下载 Qwen3-4B 模型与 llama.cpp 运行时，支持离线英文对话与深度歌词解析。"
  Pop $0

  ${NSD_CreateRadioButton} 0 88u 100% 14u "在线 API 模式（高准确度 · 不占本机显存/磁盘）"
  Pop $RadioApi
  ${NSD_CreateLabel} 14u 102u 92% 22u "无需下载本地大模型；安装完成后在软件「设置」填入 API 地址、模型与 Key 即可使用。"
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
  !insertmacro MUI_DESCRIPTION_TEXT ${SEC_CORE} "核心桌面播放器、内置 Oxford 5000 词典与短语搭配库、起始英语曲库及桌面快捷方式（开箱即用）。"
  !insertmacro MUI_DESCRIPTION_TEXT ${SEC_LANG} "安装联网搜歌下载组件与 spaCy 英文词性/词形分析模型（en_core_web_sm）。若本机未装 Python 将自动配置便携版 Python。"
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
