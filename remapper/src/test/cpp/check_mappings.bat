@echo off
rem Usage: check_mappings.bat <dir with mappings.hpp and mappings.json> <work dir>
rem Newest Visual Studio with the x64 C++ tools, whatever edition or folder.
rem pushd keeps "(x86)" out of the for /f command, where its ")" would end the block.
set "SZ_VS="
pushd "%ProgramFiles(x86)%\Microsoft Visual Studio\Installer" 2>nul && (
  for /f "usebackq delims=" %%I in (`.\vswhere.exe -latest -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath`) do set "SZ_VS=%%I"
  popd
)
if not defined SZ_VS (echo Visual Studio with x64 C++ tools not found & exit /b 1)
call "%SZ_VS%\VC\Auxiliary\Build\vcvars64.bat" >nul || exit /b 1
python "%~dp0gen_detect_cases.py" "%~1\mappings.json" "%~2\detect_cases.hpp" || exit /b 1
python "%~dp0gen_codec_cases.py" "%~1\codec_tests.json" "%~2\codec_cases.hpp" || exit /b 1
for %%S in (c++17 c++20) do (
  cl /nologo /std:%%S /W4 /WX /bigobj /EHsc /permissive- /I "%~1" /I "%~2" "%~dp0check_mappings.cpp" /Fo"%~2\check_%%S.obj" /Fe"%~2\check_%%S.exe" >"%~2\cl_%%S.log" || (type "%~2\cl_%%S.log" & exit /b 1)
  echo compiled %%S
)
"%~2\check_c++20.exe" > "%~2\dump_hpp.txt" || exit /b 1
python "%~dp0check_mappings.py" "%~1\mappings.json" > "%~2\dump_json.txt" || exit /b 1
fc /n "%~2\dump_hpp.txt" "%~2\dump_json.txt" >nul && echo HPP and JSON match || (fc /n "%~2\dump_hpp.txt" "%~2\dump_json.txt" & exit /b 1)
