Unicode true
!include "MUI2.nsh"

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

!insertmacro MUI_PAGE_WELCOME
!insertmacro MUI_PAGE_COMPONENTS
!insertmacro MUI_PAGE_DIRECTORY
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_PAGE_FINISH

!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES

!insertmacro MUI_LANGUAGE "SimpChinese"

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

Section /o "本地 4B AI 模型包 (Qwen3-4B，约 2.58 GB)" SEC_AI4B
  DetailPrint "正在下载本地 4B 对话与歌词精讲模型（约 2.58 GB，请保持联网）..."
  nsExec::ExecToLog 'powershell -NoProfile -ExecutionPolicy Bypass -File "$INSTDIR\install_deps.ps1" -InstDir "$INSTDIR" -Mode ai4b'
SectionEnd

!insertmacro MUI_FUNCTION_DESCRIPTION_BEGIN
  !insertmacro MUI_DESCRIPTION_TEXT ${SEC_CORE} "核心桌面播放器、内置 Oxford 5000 词典与短语搭配库、起始英语曲库及桌面快捷方式（开箱即用）。"
  !insertmacro MUI_DESCRIPTION_TEXT ${SEC_LANG} "安装联网搜歌下载组件与 spaCy 英文词性/词形分析模型（en_core_web_sm）。需要本机已安装 Python 3。"
  !insertmacro MUI_DESCRIPTION_TEXT ${SEC_AI4B} "下载离线 4B 伴学模型与 llama.cpp 运行时（约需 2.58 GB 空间）。不选也可使用内置轻量伴学与查词，或后续在设置中开启 API / 再行安装。"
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
