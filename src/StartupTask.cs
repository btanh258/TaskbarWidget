using System;
using System.Diagnostics;
using System.IO;
using System.Reflection;
using System.Runtime.InteropServices;
using System.Security.AccessControl;
using System.Security.Principal;
using System.Windows.Forms;

namespace BatteryBar
{
    static class StartupTask
    {
        public static string UserSid
        {
            get { using (var id = WindowsIdentity.GetCurrent()) return id.User.Value; }
        }
        static string ProgramFiles { get { return Environment.GetFolderPath(Environment.SpecialFolder.ProgramFiles); } }
        static string Root { get { return Path.Combine(ProgramFiles, "TaskbarWidget"); } }
        public static string DirectoryPath { get { return Path.Combine(Root, UserSid); } }
        public static string Exe { get { return Path.Combine(DirectoryPath, "TaskbarWidget.exe"); } }
        static string Name { get { return "TaskbarWidget-" + UserSid; } }
        public static bool IsProtectedCopy { get { return string.Equals(Application.ExecutablePath, Exe, StringComparison.OrdinalIgnoreCase); } }

        static void CheckProtection(FileSystemInfo item)
        {
            if ((item.Attributes & FileAttributes.ReparsePoint) != 0)
                throw new IOException("The administrator installation contains a redirected path.");
            var dir = item as DirectoryInfo;
            FileSystemSecurity acl = dir != null ? (FileSystemSecurity)dir.GetAccessControl() : ((FileInfo)item).GetAccessControl();
            if (!Trusted((SecurityIdentifier)acl.GetOwner(typeof(SecurityIdentifier))))
                throw new UnauthorizedAccessException("The administrator installation has an untrusted owner.");
            const FileSystemRights write = FileSystemRights.Write | FileSystemRights.Delete | FileSystemRights.DeleteSubdirectoriesAndFiles |
                FileSystemRights.ChangePermissions | FileSystemRights.TakeOwnership;
            foreach (FileSystemAccessRule rule in acl.GetAccessRules(true, true, typeof(SecurityIdentifier)))
                if (rule.AccessControlType == AccessControlType.Allow && (rule.PropagationFlags & PropagationFlags.InheritOnly) == 0 &&
                    ((rule.FileSystemRights & write) != 0 || ((uint)rule.FileSystemRights & 0x50000000u) != 0) && !Trusted((SecurityIdentifier)rule.IdentityReference))
                    throw new UnauthorizedAccessException("The administrator installation grants write access to a non-administrator.");
        }

        static bool Trusted(SecurityIdentifier sid)
        {
            return sid.IsWellKnown(WellKnownSidType.LocalSystemSid) || sid.IsWellKnown(WellKnownSidType.BuiltinAdministratorsSid)
                || sid.Value == "S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464"; // TrustedInstaller
        }

        static void SecureAcl(FileSystemSecurity acl, InheritanceFlags inherit)
        {
            var admins = new SecurityIdentifier(WellKnownSidType.BuiltinAdministratorsSid, null);
            acl.SetOwner(admins);
            acl.SetAccessRuleProtection(true, false);
            bool modified;
            foreach (var sid in new[] { admins, new SecurityIdentifier(WellKnownSidType.LocalSystemSid, null),
                new SecurityIdentifier(WellKnownSidType.BuiltinUsersSid, null) })
                acl.ModifyAccessRule(AccessControlModification.Add, new FileSystemAccessRule(sid,
                    sid.IsWellKnown(WellKnownSidType.BuiltinUsersSid) ? FileSystemRights.ReadAndExecute : FileSystemRights.FullControl,
                    inherit, PropagationFlags.None, AccessControlType.Allow), out modified);
        }

        static void CheckDirectories(bool create)
        {
            CheckProtection(new DirectoryInfo(ProgramFiles));
            foreach (string path in new[] { Root, DirectoryPath })
            {
                if (create && !Directory.Exists(path))
                {
                    var acl = new DirectorySecurity();
                    SecureAcl(acl, InheritanceFlags.ContainerInherit | InheritanceFlags.ObjectInherit);
                    Directory.CreateDirectory(path, acl);
                }
                CheckProtection(new DirectoryInfo(path));
            }
        }

        public static bool IsCurrentVersion()
        {
            if (!File.Exists(Exe)) return false;
            Version installed;
            return Version.TryParse(FileVersionInfo.GetVersionInfo(Exe).FileVersion, out installed) &&
                installed >= new Version(Program.Version + ".0");
        }

        static void PrepareExecutable()
        {
            if (!Program.IsInstalledCopy && !IsProtectedCopy)
                throw new InvalidOperationException("Install Taskbar Widget before enabling administrator startup.");
            CheckDirectories(true);
            if (File.Exists(Exe))
            {
                CheckProtection(new FileInfo(Exe));
                if (IsCurrentVersion()) return;
            }
            if (!IsProtectedCopy)
            {
                string temp = Path.Combine(DirectoryPath, Guid.NewGuid().ToString("N") + ".tmp");
                try
                {
                    // Create the destination with the protected directory's ACL.
                    var acl = new FileSecurity();
                    SecureAcl(acl, InheritanceFlags.None);
                    using (var src = File.OpenRead(Application.ExecutablePath))
                    using (var dst = new FileStream(temp, FileMode.CreateNew, FileSystemRights.Write, FileShare.None, 8192, FileOptions.None, acl)) src.CopyTo(dst);
                    CheckProtection(new FileInfo(temp));
                    if (File.Exists(Exe)) File.Replace(temp, Exe, null);
                    else File.Move(temp, Exe);
                }
                finally { if (File.Exists(temp)) File.Delete(temp); }
            }
            CheckProtection(new FileInfo(Exe));
        }

        // These three IDispatch calls also run on every normal startup. Calling
        // them directly keeps the C# dynamic binder out of the resident widget.
        static object Invoke(object target, string method, params object[] args)
        {
            return target.GetType().InvokeMember(method, BindingFlags.InvokeMethod | BindingFlags.OptionalParamBinding,
                null, target, args);
        }

        static object Service()
        {
            object service = Activator.CreateInstance(Type.GetTypeFromProgID("Schedule.Service"));
            Invoke(service, "Connect");
            return service;
        }

        static object RootFolder(object service) { return Invoke(service, "GetFolder", @"\"); }

        static object Lookup(object folder, string name)
        {
            try { return Invoke(folder, "GetTask", name); }
            catch (TargetInvocationException e)
            {
                if (e.InnerException != null && e.InnerException.HResult == unchecked((int)0x80070002)) return null;
                throw;
            }
            catch (FileNotFoundException) { return null; }
            catch (COMException e) { if ((uint)e.ErrorCode == 0x80070002) return null; throw; }
        }

        static bool OwnLegacy(dynamic task)
        {
            if (task == null) return false;
            string account = task.Definition.Principal.UserId;
            if (string.IsNullOrEmpty(account)) return false;
            return account.StartsWith("S-1-", StringComparison.OrdinalIgnoreCase) ? account == UserSid :
                ((SecurityIdentifier)new NTAccount(account).Translate(typeof(SecurityIdentifier))).Value == UserSid;
        }

        public static bool Registered()
        {
            return Lookup(RootFolder(Service()), Name) != null;
        }

        public static bool LegacyRegistered(bool onlyThisExecutable = false)
        {
            object task = Lookup(RootFolder(Service()), "TaskbarWidget");
            return task != null && MatchesLegacy(task, onlyThisExecutable);
        }

        static bool MatchesLegacy(dynamic task, bool onlyThisExecutable)
        {
            if (!OwnLegacy(task)) return false;
            if (!onlyThisExecutable) return true;
            string target = task.Definition.Actions.Item(1).Path;
            return !string.IsNullOrEmpty(target) && string.Equals(target.Trim('"'), Application.ExecutablePath, StringComparison.OrdinalIgnoreCase);
        }

        // Only the helper manages tasks. The caller owns its HKCU and settings
        // and commits them after this operation reports success.
        internal static dynamic Definition(dynamic service)
        {
            dynamic definition = service.NewTask(0);
            definition.Principal.UserId = UserSid;
            definition.Principal.LogonType = 3; // interactive token
            definition.Principal.RunLevel = 1; // highest
            definition.Triggers.Create(9).UserId = UserSid;
            dynamic action = definition.Actions.Create(0);
            action.Path = Exe;
            action.WorkingDirectory = DirectoryPath;
            action.Arguments = "--admin-logon";
            definition.Settings.DisallowStartIfOnBatteries = false;
            definition.Settings.StopIfGoingOnBatteries = false;
            definition.Settings.ExecutionTimeLimit = "PT0S";
            return definition;
        }

        public static void Configure(bool enable)
        {
            if (!PawnIo.IsAdmin()) throw new UnauthorizedAccessException("Administrator permission is required.");
            dynamic service = Service();
            dynamic folder = service.GetFolder(@"\");
            bool legacy = OwnLegacy(Lookup(folder, "TaskbarWidget"));
            bool existing = Lookup(folder, Name) != null;
            if (enable)
            {
                PrepareExecutable();
                dynamic definition = Definition(service);
                string security = "O:BAG:BAD:P(A;;FA;;;SY)(A;;FA;;;BA)(A;;GRGX;;;" + UserSid + ")";
                folder.RegisterTaskDefinition(Name, definition, 6 | 0x10, UserSid, null, 3, security);
                try { if (legacy) folder.DeleteTask("TaskbarWidget", 0); }
                catch { if (!existing) folder.DeleteTask(Name, 0); throw; }
            }
            else
            {
                if (legacy) folder.DeleteTask("TaskbarWidget", 0);
                if (existing) folder.DeleteTask(Name, 0);
            }
        }

        public static void Change(bool enable)
        {
            if (PawnIo.IsAdmin()) { Configure(enable); return; }
            CallHelper(enable ? "on" : "off");
        }

        public static void Uninstall()
        {
            if (!PawnIo.IsAdmin()) { CallHelper("cleanup"); return; }
            Configure(false);
            RemoveCopy();
        }

        static void CallHelper(string operation)
        {
            var psi = new ProcessStartInfo(Application.ExecutablePath, "/configure-startup " + operation + " " + UserSid);
            psi.UseShellExecute = true;
            psi.Verb = "runas";
            using (var process = Process.Start(psi))
            {
                process.WaitForExit();
                if (process.ExitCode != 0) throw new InvalidOperationException("Windows could not apply the startup change.");
            }
        }

        public static void Run()
        {
            dynamic folder = RootFolder(Service());
            folder.GetTask(Name).Run(null);
        }

        // Only known files in this user's protected installation are removed.
        public static void RemoveCopy()
        {
            if (!Directory.Exists(DirectoryPath)) return;
            CheckDirectories(false);
            if (File.Exists(Exe)) CheckProtection(new FileInfo(Exe));
            Installer.RemoveAfterExit(Exe);
        }
    }
}
